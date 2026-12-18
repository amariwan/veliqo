use crate::{Result, util::*};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    task_id: String,
    status: Status,
    owner: String,
    #[serde(rename = "base_revision")]
    _base_revision: Option<String>,
    summary: String,
    changes: Vec<Change>,
    verification: Vec<Verification>,
    #[serde(rename = "metrics")]
    _metrics: Option<BTreeMap<String, f64>>,
    #[serde(rename = "remaining_risks")]
    _remaining_risks: Vec<String>,
    #[serde(rename = "blockers")]
    _blockers: Option<Vec<String>>,
    #[serde(rename = "handoff_to")]
    _handoff_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Completed,
    Partial,
    Blocked,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    path: String,
    kind: Kind,
    #[serde(rename = "note")]
    _note: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Added,
    Modified,
    Removed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verification {
    command: String,
    result: Outcome,
    #[serde(rename = "evidence")]
    _evidence: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Pass,
    Fail,
    Skipped,
}

fn load(path: &str) -> Result<Handoff> {
    let doc: Handoff = serde_json::from_slice(&std::fs::read(path)?)?;
    if doc.task_id.trim().is_empty()
        || doc.owner.trim().is_empty()
        || doc.summary.trim().is_empty()
        || doc.summary.chars().count() > 600
    {
        return fail(format!("invalid handoff identity or summary: {path}"));
    }
    let mut paths = BTreeSet::new();
    for change in &doc.changes {
        let p = Path::new(&change.path);
        if change.path.contains('\\')
            || change.path.contains(':')
            || p.components().any(|c| !matches!(c, Component::Normal(_)))
            || !paths.insert(&change.path)
        {
            return fail(format!("invalid or repeated change path: {}", change.path));
        }
    }
    if doc.verification.iter().any(|v| v.command.trim().is_empty()) {
        return fail("empty verification command");
    }
    Ok(doc)
}

pub fn check(paths: &[String], conflicts: bool) -> Result<()> {
    if paths.is_empty() || (!conflicts && paths.len() != 1) {
        return fail("handoff-check requires one file; conflicts requires one or more");
    }
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in paths {
        let doc = load(path)?;
        for change in doc.changes {
            owners
                .entry(change.path)
                .or_default()
                .push(format!("{} ({})", doc.task_id, doc.owner));
        }
    }
    let mut count = 0;
    for (path, owners) in owners {
        if owners.len() > 1 {
            println!("{path}: {}", owners.join(", "));
            count += 1;
        }
    }
    if count > 0 {
        return fail(format!("{count} handoff ownership conflicts"));
    }
    println!("Handoffs valid");
    Ok(())
}

pub fn verify(args: &[String]) -> Result<()> {
    let path = args.first().ok_or("verify-handoff requires a file")?;
    let doc = load(path)?;
    let workspace = Path::new(option(args, "--workspace").unwrap_or(".")).canonicalize()?;
    let timeout: u64 = option(args, "--timeout").unwrap_or("1800").parse()?;
    if timeout == 0 || timeout > 3600 {
        return fail("timeout must be between 1 and 3600 seconds");
    }
    let mut findings = Vec::new();
    for change in &doc.changes {
        let path = workspace.join(&change.path);
        // Reject links escaping the workspace even when the final component is absent.
        let mut ancestor = path.as_path();
        while !ancestor.try_exists()? {
            ancestor = ancestor.parent().ok_or("no existing ancestor")?;
        }
        if !ancestor.canonicalize()?.starts_with(&workspace) {
            findings.push(format!("path escapes workspace: {}", change.path));
            continue;
        }
        let exists = path.try_exists()?;
        if matches!(change.kind, Kind::Removed) == exists {
            findings.push(format!("change does not match filesystem: {}", change.path));
        }
    }
    let execute = has(args, "--execute");
    if execute {
        for entry in &doc.verification {
            if entry.result == Outcome::Skipped {
                continue;
            }
            // Execute argv directly, with no shell expansion.
            let words = shell_words::split(&entry.command)?;
            let (program, argv) = words.split_first().ok_or("empty command")?;
            let mut child = Command::new(program)
                .args(argv)
                .current_dir(&workspace)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let start = Instant::now();
            let success = loop {
                if let Some(status) = child.try_wait()? {
                    break Some(status.success());
                }
                if start.elapsed() >= Duration::from_secs(timeout) {
                    child.kill()?;
                    child.wait()?;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            if success.is_none() {
                findings.push(format!("verification timed out: {}", entry.command));
            } else if success != Some(entry.result == Outcome::Pass) {
                findings.push(format!("verification result differs: {}", entry.command));
            }
        }
    }
    let status = if !findings.is_empty() {
        "rejected"
    } else if execute
        && matches!(doc.status, Status::Completed)
        && doc
            .verification
            .iter()
            .any(|v| v.result != Outcome::Skipped)
    {
        "verified"
    } else {
        "partial"
    };
    println!("{}: {status} (commands executed: {execute})", doc.task_id);
    for finding in &findings {
        println!("  {finding}");
    }
    if findings.is_empty() {
        Ok(())
    } else {
        fail("handoff verification failed")
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
