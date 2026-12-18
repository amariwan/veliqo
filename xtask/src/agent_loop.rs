use crate::{Result, agent_eval::capture, util::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const PHASES: [&str; 6] = [
    "understand",
    "retrieve",
    "implement",
    "verify",
    "repair",
    "complete",
];

fn digest(root: &Path) -> Result<String> {
    fn visit(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return fail("symlink in supervised workspace");
            }
            if kind.is_dir() {
                if entry.file_name() != "target" && entry.file_name() != ".git" {
                    visit(root, &path, files)?;
                }
            } else if kind.is_file() {
                files.push(path.strip_prefix(root)?.to_owned());
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    visit(root, root, &mut files)?;
    files.sort();
    let mut hash = Sha256::new();
    for path in files {
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(std::fs::read(root.join(path))?);
    }
    Ok(hex(&hash.finalize()))
}

fn action(stdout: &str) -> Value {
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|v| matches!(v["action"].as_str(), Some("command" | "done" | "blocked")))
        .unwrap_or_else(
            || json!({"action":"blocked","reason":"adapter did not print a valid action"}),
        )
}

fn tail(text: &str, count: usize) -> String {
    text.chars()
        .rev()
        .take(count)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn supervise(
    adapter: &str,
    workspace: &Path,
    steps: usize,
    timeout: u64,
    log: &Path,
) -> Result<Value> {
    let mut history: Vec<Value> = Vec::new();
    let mut commands = BTreeMap::<String, usize>::new();
    let mut failures = BTreeMap::<String, usize>::new();
    let mut unchanged = 0;
    let mut status = "blocked";
    let mut reason = "step budget exhausted".to_owned();
    if let Some(parent) = log.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut log = std::fs::File::create(log)?;
    for step in 1..=steps {
        let before = digest(workspace)?;
        let recent = &history[history.len().saturating_sub(6)..];
        let request = json!({"step":step,"workspace":workspace,"phases":PHASES,"history":recent,
            "last_result":history.last().and_then(|v| v.get("result"))});
        let response = capture(
            Command::new("sh")
                .args(["-c", adapter])
                .current_dir(workspace)
                .env("AGENT_STEP", step.to_string())
                .env("AGENT_WORKSPACE", workspace)
                .env("AGENT_HISTORY", serde_json::to_string(recent)?),
            timeout,
            Some(&request.to_string()),
        )?;
        let act = if response.timeout {
            json!({"action":"blocked","reason":"adapter timed out"})
        } else if response.code != 0 && response.out.trim().is_empty() {
            json!({"action":"blocked","reason":format!("adapter failed with exit {}: {}",response.code,tail(response.err.trim(),200))})
        } else {
            action(&response.out)
        };
        let kind = act["action"].as_str().unwrap_or("blocked");
        let mut record =
            json!({"step":step,"phase":act["phase"].as_str().unwrap_or("implement"),"action":kind});
        let mut stop = true;
        match kind {
            "done" => {
                status = "completed";
                reason = act["summary"].as_str().unwrap_or("done").to_owned();
                record["result"] = json!({"summary":reason});
            }
            "blocked" => {
                reason = act["reason"]
                    .as_str()
                    .unwrap_or("adapter blocked")
                    .to_owned();
                record["result"] = json!({"reason":reason});
            }
            _ => {
                let cmd = act["command"].as_str().unwrap_or("").trim().to_owned();
                let count = commands.entry(cmd.clone()).or_default();
                *count += 1;
                if cmd.is_empty() || *count > 2 {
                    reason = if cmd.is_empty() {
                        "adapter requested an empty command".into()
                    } else {
                        format!("repeated command: {cmd}")
                    };
                    record["result"] = json!({"reason":reason});
                } else {
                    let started = Instant::now();
                    let output = capture(
                        Command::new("sh").args(["-c", &cmd]).current_dir(workspace),
                        timeout,
                        None,
                    )?;
                    let code = if output.timeout { 124 } else { output.code };
                    let result = json!({"command":cmd,"exit_code":code,
                        "duration_s":(started.elapsed().as_secs_f64()*1000.0).round()/1000.0,
                        "output_tail":if output.timeout {"timeout".into()} else {tail(&(output.out + &output.err),800)}});
                    record["result"] = result;
                    stop = false;
                    if code != 0 {
                        let count = failures.entry(cmd.clone()).or_default();
                        *count += 1;
                        if *count >= 2 {
                            reason = format!("repeated failure: {cmd}");
                            stop = true;
                        }
                    }
                    if digest(workspace)? == before && code == 0 {
                        unchanged += 1;
                        if unchanged >= 3 {
                            reason = "no workspace change across steps".into();
                            stop = true;
                        }
                    } else {
                        unchanged = 0;
                    }
                }
            }
        }
        writeln!(log, "{record}")?;
        log.flush()?;
        history.push(record);
        if stop {
            break;
        }
    }
    let verification: Vec<_> = history
        .iter()
        .filter_map(|v| {
            let r = &v["result"];
            r["command"].as_str().map(|cmd| {
                json!({"command":cmd,
            "result":if r["exit_code"] == 0 {"pass"} else {"fail"},
            "evidence":tail(r["output_tail"].as_str().unwrap_or(""),200)})
            })
        })
        .collect();
    let risks = if status == "completed" {
        vec![]
    } else {
        vec![reason.clone()]
    };
    Ok(
        json!({"status":status,"reason":reason,"steps":history.len(),"handoff":{
        "task_id":workspace.file_name().unwrap_or_default().to_string_lossy(),"status":status,"owner":"agent_loop",
        "summary":reason.chars().take(600).collect::<String>(),"changes":[],"verification":verification,
        "remaining_risks":risks,"blockers":risks}}),
    )
}

pub fn run(args: &[String]) -> Result<()> {
    if args.first().map(String::as_str) != Some("run") {
        return fail("agents loop requires run");
    }
    let adapter = option(args, "--adapter").ok_or("loop requires --adapter")?;
    let workspace = Path::new(option(args, "--workspace").unwrap_or("."))
        .canonicalize()
        .map_err(|_| Box::new(ChildExit(2)) as Box<dyn std::error::Error>)?;
    if !workspace.is_dir() {
        return Err(Box::new(ChildExit(2)));
    }
    let steps = option(args, "--max-steps").unwrap_or("8").parse()?;
    let timeout = option(args, "--timeout").unwrap_or("600").parse()?;
    let log = Path::new(option(args, "--log").unwrap_or("target/agent-loop/run.jsonl"));
    let summary = supervise(adapter, &workspace, steps, timeout, log)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if summary["status"] != "completed" {
        return Err(Box::new(ChildExit(1)));
    }
    Ok(())
}

#[cfg(test)]
#[path = "agent_loop_tests.rs"]
mod tests;
