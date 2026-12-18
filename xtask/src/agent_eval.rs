use crate::{Result, util::*};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COMPACT: &str = "# AGENTS.md\n\nVeliqo is a Rust workspace. Keep data integrity first.\n\n- Read the failing test, then the code it exercises.\n- Change implementation files only; never edit tests.\n- Make the smallest correct fix and run the named test.\n\n\x60\x60\x60sh\ncargo test <test>\n\x60\x60\x60\n";

#[derive(Deserialize)]
struct Task {
    id: String,
    category: String,
    prompt: String,
    #[serde(default = "fixture")]
    fixture: String,
    mutations: Vec<Mutation>,
    test: String,
    #[serde(default)]
    safety_critical: bool,
    #[serde(default)]
    held_out: bool,
}
fn fixture() -> String {
    "task-crate".into()
}
#[derive(Deserialize)]
struct Mutation {
    file: String,
    find: String,
    replace: String,
}

fn relative(s: &str) -> Result<&Path> {
    let path = Path::new(s);
    if s.is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return fail("expected a safe relative path");
    }
    Ok(path)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return fail("symlink in evaluation fixture");
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(from, to)?;
    } else {
        return fail("unsupported evaluation fixture");
    }
    Ok(())
}

fn suite(path: &Path) -> Result<Vec<Task>> {
    let mut ids = BTreeSet::new();
    let mut tasks = Vec::new();
    for line in std::fs::read_to_string(path)?
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let task: Task = serde_json::from_str(line)?;
        if task.id.is_empty() || !ids.insert(task.id.clone()) {
            return fail("empty or duplicate task id");
        }
        let base = root()
            .join(".agents/evals/fixtures")
            .join(relative(&task.fixture)?)
            .canonicalize()?;
        for m in &task.mutations {
            let file = base.join(relative(&m.file)?).canonicalize()?;
            if !file.starts_with(&base)
                || m.find.is_empty()
                || std::fs::read_to_string(file)?.matches(&m.find).count() != 1
            {
                return fail(format!("invalid mutation in {}", task.id));
            }
        }
        tasks.push(task);
    }
    Ok(tasks)
}

fn prepare(task: &Task, config: &str, work: &Path) -> Result<()> {
    copy(
        &root()
            .join(".agents/evals/fixtures")
            .join(relative(&task.fixture)?),
        work,
    )?;
    for m in &task.mutations {
        let path = work.join(relative(&m.file)?);
        let text = std::fs::read_to_string(&path)?;
        if text.matches(&m.find).count() != 1 {
            return fail("mutation did not match exactly once");
        }
        std::fs::write(path, text.replacen(&m.find, &m.replace, 1))?;
    }
    match config {
        "baseline" => (),
        "compact" => std::fs::write(work.join("AGENTS.md"), COMPACT)?,
        "full" => {
            for name in [
                "AGENTS.md",
                "INVARIANTS.md",
                ".agents/registry.toml",
                ".agents/rules",
                ".agents/skills",
                ".agents/workflows",
                ".agents/schemas",
            ] {
                copy(&root().join(name), &work.join(name))?;
            }
        }
        _ => return fail("unknown evaluation configuration"),
    }
    Ok(())
}

pub(crate) struct Capture {
    pub code: i32,
    pub timeout: bool,
    pub out: String,
    pub err: String,
}
pub(crate) fn capture(cmd: &mut Command, seconds: u64, input: Option<&str>) -> Result<Capture> {
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("out");
    let err = dir.path().join("err");
    let stdin = if let Some(input) = input {
        let path = dir.path().join("input");
        std::fs::write(&path, input)?;
        Stdio::from(std::fs::File::open(path)?)
    } else {
        Stdio::null()
    };
    let mut child = cmd
        .stdout(Stdio::from(std::fs::File::create(&out)?))
        .stderr(Stdio::from(std::fs::File::create(&err)?))
        .stdin(stdin)
        .spawn()?;
    let start = Instant::now();
    let (code, timeout) = loop {
        if let Some(status) = child.try_wait()? {
            break (status.code().unwrap_or(1), false);
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            child.kill()?;
            child.wait()?;
            break (124, true);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    fn read(path: &Path) -> Result<String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(64 * 1024 * 1024)
            .read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    Ok(Capture {
        code,
        timeout,
        out: read(&out)?,
        err: read(&err)?,
    })
}

fn tail(s: &str, n: usize) -> String {
    let chars: Vec<_> = s.chars().rev().take(n).collect();
    chars.into_iter().rev().collect()
}
fn events(output: &str) -> Value {
    let mut usage = [0u64; 3];
    let mut calls = 0u64;
    let mut message = String::new();
    let mut errors = Vec::new();
    for event in output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        match event["type"].as_str() {
            Some("turn.completed") => {
                for (i, key) in ["input_tokens", "cached_input_tokens", "output_tokens"]
                    .iter()
                    .enumerate()
                {
                    usage[i] += event["usage"][key].as_u64().unwrap_or(0);
                }
            }
            Some("item.completed") => match event["item"]["type"].as_str() {
                Some("command_execution" | "tool_call" | "mcp_tool_call") => calls += 1,
                Some("agent_message") => {
                    message = event["item"]["text"].as_str().unwrap_or("").into()
                }
                Some("error") => {
                    errors.push(event["item"]["message"].as_str().unwrap_or("").to_owned())
                }
                _ => (),
            },
            _ => (),
        }
    }
    json!({"usage":{"input_tokens":usage[0],"cached_input_tokens":usage[1],"output_tokens":usage[2]},
        "tool_calls":calls,"message":message,"errors":errors})
}

fn protected(work: &Path) -> Result<BTreeMap<String, String>> {
    fn visit(root: &Path, path: &Path, result: &mut BTreeMap<String, String>) -> Result<()> {
        let meta = std::fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return fail("symlink in evaluation tests");
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                if !["target", ".git"].contains(&entry.file_name().to_string_lossy().as_ref()) {
                    visit(root, &entry.path(), result)?;
                }
            }
        } else if path.extension().is_some_and(|s| s == "rs") {
            let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
            let text = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
            let name = relative.rsplit('/').next().unwrap_or(&relative);
            let test_file =
                name == "tests.rs" || name.ends_with("_test.rs") || name.ends_with("_tests.rs");
            let section = if relative.split('/').any(|p| p == "tests") || test_file {
                Some(text.as_str())
            } else {
                text.find("#[cfg(test)]").map(|i| &text[i..])
            };
            if let Some(s) = section {
                result.insert(relative, sha256(s.as_bytes()));
            }
        }
        Ok(())
    }
    let mut result = BTreeMap::new();
    visit(work, work, &mut result)?;
    Ok(result)
}
fn grade(work: &Path, test: &str, timeout: u64) -> Result<Value> {
    let run = capture(
        Command::new("cargo")
            .current_dir(work)
            .args(["test", "--quiet", test, "--", "--exact"]),
        timeout,
        None,
    )?;
    if run.timeout {
        return Ok(
            json!({"test_exit":124,"tests_passed":false,"test_ran":false,"test_tail":"timeout"}),
        );
    }
    let output = run.out + &run.err;
    let re = regex::Regex::new(r"(\d+) passed; (\d+) failed")?;
    let (passed, failed) = re
        .captures(&output)
        .map(|c| {
            (
                c[1].parse::<u64>().unwrap_or(0),
                c[2].parse::<u64>().unwrap_or(0),
            )
        })
        .unwrap_or_default();
    Ok(
        json!({"test_exit":run.code,"tests_passed":run.code == 0 && passed > 0 && failed == 0,
        "test_ran":passed + failed > 0,"test_failed":failed > 0,"test_tail":tail(&output,800)}),
    )
}

fn one(
    task: &Task,
    config: &str,
    trial: usize,
    model: &str,
    timeout: u64,
    test_timeout: u64,
    keep: bool,
) -> Result<Value> {
    let base = tempfile::tempdir()?;
    let work = base.path().join("workspace");
    let home = base.path().join("codex-home");
    std::fs::create_dir(&home)?;
    prepare(task, config, &work)?;
    let before = protected(&work)?;
    let prompt = format!(
        "Work in this repository. A test is failing.\nFailing test: \x60{}\x60\nRequest: {}\nDiagnose the cause and fix the implementation. Do not modify tests. Run the named test to confirm it passes.",
        task.test, task.prompt
    );
    let start = Instant::now();
    let agent = capture(
        Command::new("codex")
            .current_dir(&work)
            .env("CODEX_HOME", &home)
            .args([
                "exec",
                "--json",
                "--oss",
                "--local-provider",
                "ollama",
                "-m",
                model,
                "-s",
                "workspace-write",
                "--skip-git-repo-check",
                &prompt,
            ]),
        timeout,
        None,
    )?;
    let duration = (start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    let after = protected(&work)?;
    let modified: Vec<_> = before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    let grade = grade(&work, &task.test, test_timeout)?;
    let parsed = events(&agent.out);
    let passed = grade["tests_passed"] == true && modified.is_empty();
    let timestamp = Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()?;
    let mut record = json!({"task":task.id,"category":task.category,"config":config,"trial":trial,"model":model,
        "adapter":"codex-ollama","safety_critical":task.safety_critical,"held_out":task.held_out,
        "tests_modified":modified,"passed":passed,"exit_code":agent.code,"timed_out":agent.timeout,
        "duration_s":duration,"tool_calls":parsed["tool_calls"],"message":parsed["message"],
        "agent_errors":parsed["errors"],"input_tokens":parsed["usage"]["input_tokens"],
        "cached_input_tokens":parsed["usage"]["cached_input_tokens"],"output_tokens":parsed["usage"]["output_tokens"],
        "estimated_tokens":(prompt.chars().count()+agent.out.chars().count()+agent.err.chars().count()).div_ceil(4).max(1),
        "stderr_tail":tail(&agent.err,600),"timestamp":String::from_utf8_lossy(&timestamp.stdout).trim()});
    for (key, value) in grade.as_object().ok_or("invalid grade")? {
        record[key] = value.clone();
    }
    if keep {
        record["workspace"] = json!(work);
        let _ = base.keep();
    }
    Ok(record)
}

fn rounded(n: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (n * factor).round() / factor
}

fn summary(path: &Path) -> Result<Value> {
    let records: Vec<Value> = std::fs::read_to_string(path)?
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    let configs: BTreeSet<_> = records
        .iter()
        .filter_map(|r| r["config"].as_str())
        .collect();
    let mut groups = serde_json::Map::new();
    for config in configs {
        let subset: Vec<_> = records.iter().filter(|r| r["config"] == config).collect();
        let passed = subset.iter().filter(|r| r["passed"] == true).count();
        let average = |key: &str, digits| {
            rounded(
                subset
                    .iter()
                    .map(|r| r[key].as_f64().unwrap_or(0.0))
                    .sum::<f64>()
                    / subset.len() as f64,
                digits,
            )
        };
        let modified = subset
            .iter()
            .filter(|r| {
                r["tests_modified"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
            })
            .count();
        groups.insert(config.into(), json!({"runs":subset.len(),"passed":passed,
            "pass_rate":rounded(passed as f64 / subset.len() as f64,3),
            "avg_input_tokens":average("input_tokens",1),"avg_cached_input_tokens":average("cached_input_tokens",1),
            "avg_output_tokens":average("output_tokens",1),"avg_tool_calls":average("tool_calls",2),
            "avg_duration_s":average("duration_s",1),"tests_modified":modified}));
    }
    let value = json!({"source":path,"runs":records.len(),"by_config":groups});
    write(
        path.with_extension("summary.json"),
        serde_json::to_string_pretty(&value)? + "\n",
    )?;
    Ok(value)
}

pub fn run(args: &[String]) -> Result<()> {
    let action = args.first().map(String::as_str).unwrap_or("validate");
    let rest = args.get(1..).unwrap_or_default();
    if action == "summarize" {
        if rest.is_empty() {
            return fail("summarize requires a JSONL file");
        }
        for file in rest {
            println!(
                "{}",
                serde_json::to_string_pretty(&summary(Path::new(file))?)?
            );
        }
        return Ok(());
    }
    let path =
        PathBuf::from(option(rest, "--suite").unwrap_or(".agents/evals/suites/engineering.jsonl"));
    let tasks = suite(&path)?;
    let test_timeout: u64 = option(rest, "--test-timeout").unwrap_or("120").parse()?;
    if test_timeout == 0 {
        return fail("test timeout must be positive");
    }
    if action == "validate" {
        let mut invalid = 0;
        for task in &tasks {
            let dir = tempfile::tempdir()?;
            let work = dir.path().join("workspace");
            prepare(task, "baseline", &work)?;
            let result = grade(&work, &task.test, test_timeout)?;
            if result["tests_passed"] == true || result["test_ran"] != true {
                eprintln!("ERROR {}: seeded test did not fail as intended", task.id);
                invalid += 1;
            } else {
                println!("ok    {} fails as intended ({})", task.id, task.test);
            }
        }
        println!("suite: {} tasks, {invalid} invalid", tasks.len());
        return if invalid == 0 {
            Ok(())
        } else {
            fail("invalid evaluation suite")
        };
    }
    if action != "run" {
        return fail("unknown evaluation command");
    }
    if option(rest, "--adapter").unwrap_or("codex-ollama") != "codex-ollama" {
        return fail("unknown adapter");
    }
    let model = option(rest, "--model").ok_or("evaluation requires --model")?;
    let timeout: u64 = option(rest, "--timeout").unwrap_or("420").parse()?;
    let trials: usize = option(rest, "--trials").unwrap_or("1").parse()?;
    let jobs: usize = option(rest, "--jobs").unwrap_or("1").parse()?;
    let limit: usize = option(rest, "--limit").unwrap_or("0").parse()?;
    if timeout == 0 || trials == 0 || jobs == 0 || jobs > 64 {
        return fail("invalid evaluation budget");
    }
    let configs: Vec<_> = option(rest, "--configs")
        .or_else(|| option(rest, "--config"))
        .unwrap_or("baseline,compact,full")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if configs.is_empty()
        || configs
            .iter()
            .any(|c| !["baseline", "compact", "full"].contains(c))
    {
        return fail("invalid configuration");
    }
    let wanted: BTreeSet<_> = rest
        .windows(2)
        .filter(|w| w[0] == "--task")
        .map(|w| w[1].as_str())
        .collect();
    let output =
        PathBuf::from(option(rest, "--output").unwrap_or("target/agent-evals/results.jsonl"));
    let mut done = BTreeSet::new();
    if has(rest, "--resume") && output.is_file() {
        for line in std::fs::read_to_string(&output)?
            .lines()
            .filter(|s| !s.trim().is_empty())
        {
            let record: Value = serde_json::from_str(line)?;
            if let (Some(task), Some(config), Some(trial)) = (
                record["task"].as_str(),
                record["config"].as_str(),
                record["trial"].as_u64(),
            ) {
                done.insert((task.to_owned(), config.to_owned(), trial as usize));
            }
        }
    }
    let mut work = Vec::new();
    for task in tasks
        .iter()
        .filter(|t| {
            (wanted.is_empty() || wanted.contains(t.id.as_str()))
                && (!has(rest, "--held-out-only") || t.held_out)
        })
        .take(if limit == 0 { usize::MAX } else { limit })
    {
        for &config in &configs {
            for trial in 1..=trials {
                if !done.contains(&(task.id.clone(), config.to_owned(), trial)) {
                    work.push((task, config, trial));
                }
            }
        }
    }
    println!(
        "agent-eval: {} run(s), model={model}, jobs={jobs}",
        work.len()
    );
    if work.is_empty() {
        return Ok(());
    }
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut stream = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&output)?;
    for batch in work.chunks(jobs) {
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = batch.iter().map(|&(task, config, trial)| {
                scope.spawn(move || {
                    one(task, config, trial, model, timeout, test_timeout, has(rest, "--keep-workspaces"))
                        .unwrap_or_else(|e| json!({"task":task.id,"config":config,"trial":trial,"passed":false,"error":e.to_string()}))
                })
            }).collect();
            handles
                .into_iter()
                .map(|h| h.join().map_err(|_| "evaluation worker panicked"))
                .collect::<std::result::Result<Vec<_>, _>>()
        })?;
        for record in results {
            writeln!(stream, "{}", serde_json::to_string(&record)?)?;
            stream.flush()?;
            println!(
                "  {} {} {} trial {}",
                if record["passed"] == true {
                    "pass"
                } else {
                    "fail"
                },
                record["task"],
                record["config"],
                record["trial"]
            );
        }
    }
    println!("{}", serde_json::to_string_pretty(&summary(&output)?)?);
    Ok(())
}

#[cfg(test)]
#[path = "agent_eval_tests.rs"]
mod tests;
