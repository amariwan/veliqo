use crate::{Result, util::*};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::process::Command;

fn registry() -> Result<toml::Value> {
    Ok(toml::from_str(&std::fs::read_to_string(
        ".agents/registry.toml",
    )?)?)
}

pub(crate) fn skills() -> Result<Vec<toml::Value>> {
    registry()?
        .get("skills")
        .and_then(toml::Value::as_array)
        .cloned()
        .ok_or("missing skills".into())
}

pub(crate) fn words(v: &toml::Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn check() -> Result<()> {
    let reg = registry()?;
    if reg["schema_version"].as_integer() != Some(1) {
        return fail("unsupported agent registry");
    }
    for key in [
        "root_instructions",
        "invariants",
        "skills_dir",
        "rules_dir",
        "workflows_dir",
        "evals_dir",
        "schemas_dir",
    ] {
        let path = reg["harness"]
            .get(key)
            .and_then(toml::Value::as_str)
            .ok_or("missing harness path")?;
        if !Path::new(path).exists() {
            return fail(format!("missing harness path: {path}"));
        }
    }
    let mut names = BTreeSet::new();
    let mut phrases = BTreeMap::new();
    let mut paths = BTreeSet::new();
    for skill in skills()? {
        let name = skill
            .get("name")
            .and_then(toml::Value::as_str)
            .ok_or("missing skill name")?;
        let path = skill
            .get("path")
            .and_then(toml::Value::as_str)
            .ok_or("missing skill path")?;
        if !names.insert(name.to_owned()) || !paths.insert(path.to_owned()) {
            return fail(format!("duplicate skill: {name}"));
        }
        let source = std::fs::read_to_string(path)?;
        let front = source
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---"))
            .ok_or("missing skill frontmatter")?
            .0;
        if !front.lines().any(|l| l == format!("name: {name}"))
            || !front
                .lines()
                .any(|l| l.starts_with("description: ") && l.len() > 13)
        {
            return fail(format!("invalid skill frontmatter: {name}"));
        }
        for reference in words(&skill, "references") {
            if !Path::new(path)
                .parent()
                .ok_or("invalid skill path")?
                .join(reference)
                .is_file()
            {
                return fail(format!("missing reference for {name}"));
            }
        }
        for phrase in words(&skill, "activation") {
            if let Some(previous) = phrases.insert(phrase.clone(), name.to_owned()) {
                return fail(format!(
                    "activation {phrase} shared by {previous} and {name}"
                ));
            }
        }
    }
    for entry in std::fs::read_dir(".agents/skills")? {
        let path = entry?.path().join("SKILL.md");
        if path.is_file() && !paths.contains(&path.to_string_lossy().to_string()) {
            return fail(format!("unregistered skill: {}", path.display()));
        }
    }
    for entry in std::fs::read_dir(".agents/schemas")? {
        let path = entry?.path();
        if path.extension().is_some_and(|s| s == "json") && !json(&path)?.is_object() {
            return fail("invalid schema");
        }
    }
    let lessons: toml::Value = toml::from_str(&std::fs::read_to_string(".agents/lessons.toml")?)?;
    let items = lessons["lessons"].as_array().ok_or("missing lessons")?;
    if items.len() > 20 {
        return fail("too many lessons");
    }
    let mut ids = BTreeSet::new();
    for item in items {
        let id = item
            .get("id")
            .and_then(toml::Value::as_str)
            .ok_or("missing lesson id")?;
        let evidence = item
            .get("evidence")
            .and_then(toml::Value::as_str)
            .ok_or("missing lesson evidence")?;
        if !ids.insert(id) || !Path::new(evidence).exists() {
            return fail(format!("invalid lesson {id}: {evidence}"));
        }
    }
    println!(
        "Agent registry: {} skills, {} lessons",
        names.len(),
        items.len()
    );
    crate::discovery::check_if_present()?;
    Ok(())
}

fn stem(word: &str) -> &str {
    for suffix in [
        "ations", "ation", "ings", "ing", "ies", "ied", "es", "ed", "s",
    ] {
        if word.len() > suffix.len() + 3 && word.ends_with(suffix) {
            return &word[..word.len() - suffix.len()];
        }
    }
    word
}

fn tokens(text: &str) -> Vec<String> {
    const STOP: &str = "a an and are as at be before by can change check code do does for from how if in into is it its make may more must need not of on only or other our out over should so some than that the their them then there these this to under use used using via was we what when where which while will with without work you your";
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.len() >= 3 && !STOP.split_whitespace().any(|w| w == *s))
        .map(|s| stem(s).to_owned())
        .collect()
}

fn matches_tokens(phrase: &[String], task: &[String]) -> bool {
    !phrase.is_empty()
        && phrase.iter().all(|p| {
            task.iter().any(|t| {
                p == t || (p.len().min(t.len()) >= 4 && (p.starts_with(t) || t.starts_with(p)))
            })
        })
}

pub(crate) fn mandatory(task: &str) -> Vec<String> {
    let tokens = tokens(task);
    let triggers: &[(&str, &[&str])] = &[
        (
            "filesystem-safety",
            &[
                "filesystem",
                "apfs",
                "mutation",
                "file identity",
                "metadata",
                "journal",
                "crash",
                "recovery",
                "clone",
                "compression",
                "data loss",
                "unsafe",
                "directory entry",
                "buffer",
                "inode",
                "disk",
            ],
        ),
        (
            "persistence",
            &[
                "sqlite",
                "database",
                "schema migration",
                "transaction",
                "durability",
                "write ahead log",
                "cache",
            ],
        ),
        (
            "cybersecurity",
            &[
                "security",
                "threat",
                "symlink",
                "path traversal",
                "untrusted",
                "permission",
                "secret",
                "privilege",
                "injection",
            ],
        ),
    ];
    triggers
        .iter()
        .filter(|(_, phrases)| {
            phrases
                .iter()
                .any(|p| matches_tokens(&self::tokens(p), &tokens))
        })
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

pub(crate) fn rank(task: &str, files: &[&str]) -> Result<Vec<(f64, String)>> {
    let task = tokens(task);
    let mut ranked = Vec::new();
    for skill in skills()? {
        let name = skill["name"].as_str().ok_or("missing skill name")?;
        let mut score = 0.0;
        for path in words(&skill, "paths") {
            if files.iter().any(|f| {
                if path.contains('*') {
                    let pattern = regex::escape(&path).replace(r"\*", "[^/]*");
                    regex::Regex::new(&format!(r"^{pattern}(?:/.*)?$")).is_ok_and(|r| r.is_match(f))
                } else {
                    *f == path || f.starts_with(&format!("{path}/"))
                }
            }) {
                score += 0.5;
            }
        }
        for phrase in words(&skill, "activation") {
            let p = tokens(&phrase);
            if matches_tokens(&p, &task) {
                score += 2.0 * p.len() as f64;
                if task.windows(p.len()).any(|w| w == p) {
                    score += 1.0;
                }
            }
        }
        let source = std::fs::read_to_string(skill["path"].as_str().ok_or("missing skill path")?)?;
        if let Some(description) = source.lines().find_map(|s| s.strip_prefix("description: ")) {
            let unique: BTreeSet<_> = tokens(description).into_iter().collect();
            score += 0.35
                * unique
                    .iter()
                    .filter(|t| matches_tokens(std::slice::from_ref(t), &task))
                    .count() as f64;
        }
        if score > 0.0 {
            ranked.push((
                score,
                skill["priority"].as_integer().unwrap_or(0),
                name.to_owned(),
            ));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    Ok(ranked
        .into_iter()
        .map(|(score, _, name)| (score, name))
        .collect())
}

// A narrow guard for direct shell commands; shell expansion is outside its scope.
fn groups(command: &str) -> Vec<Vec<String>> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut quote = None;
    let mut escape = false;
    for c in command.chars() {
        if escape {
            part.push(c);
            escape = false;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            part.push(c);
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            part.push(c);
            if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            part.push(c);
        } else if ";&|()\n".contains(c) {
            if let Ok(words) = shell_words::split(&part)
                && !words.is_empty()
            {
                parts.push(words);
            }
            part.clear();
        } else {
            part.push(c);
        }
    }
    if let Ok(words) = shell_words::split(&part)
        && !words.is_empty()
    {
        parts.push(words);
    }
    parts
}

fn flag(args: &[String], c: char) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].contains(c))
}

fn destructive(command: &str) -> Option<&'static str> {
    for group in groups(command) {
        let mut i = 0;
        while i < group.len() {
            let exe = group[i].rsplit('/').next().unwrap_or("");
            if group[i].split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            }) {
                i += 1;
            } else if matches!(exe, "command" | "env" | "sudo") {
                i += 1;
                while i < group.len() && group[i].starts_with('-') {
                    let takes_value = matches!(
                        group[i].as_str(),
                        "-u" | "-g" | "--user" | "--group" | "--unset"
                    );
                    i += 1 + usize::from(takes_value);
                }
            } else {
                let args = &group[i + 1..];
                let opts: Vec<_> = args
                    .iter()
                    .take_while(|a| a.as_str() != "--")
                    .cloned()
                    .collect();
                match exe {
                    "rm" if (opts.iter().any(|a| a == "--recursive")
                        || flag(&opts, 'r')
                        || flag(&opts, 'R'))
                        && (opts.iter().any(|a| a == "--force") || flag(&opts, 'f')) =>
                    {
                        return Some("Recursive forced deletion requires explicit review.");
                    }
                    "diskutil"
                        if args.iter().any(|a| {
                            matches!(
                                a.to_ascii_lowercase().as_str(),
                                "erasedisk"
                                    | "erasevolume"
                                    | "partitiondisk"
                                    | "splitpartition"
                                    | "deletecontainer"
                                    | "deletevolume"
                            )
                        }) =>
                    {
                        return Some("Disk or volume destruction requires explicit review.");
                    }
                    s if s == "newfs" || s.starts_with("newfs_") => {
                        return Some("Filesystem creation requires explicit review.");
                    }
                    "dd" if args.iter().any(|a| {
                        a.starts_with("of=/dev/")
                            && ["disk", "rdisk", "sd", "nvme"]
                                .iter()
                                .any(|p| a[8..].starts_with(p))
                    }) =>
                    {
                        return Some("Writing directly to a disk requires explicit review.");
                    }
                    "git" => {
                        let mut n = 0;
                        while n < args.len() && args[n].starts_with('-') {
                            let takes_value = matches!(
                                args[n].as_str(),
                                "-C" | "-c" | "--git-dir" | "--work-tree"
                            );
                            n += 1 + usize::from(takes_value);
                        }
                        if n < args.len() {
                            let rest = &args[n + 1..];
                            match args[n].as_str() {
                                "reset" if rest.iter().any(|a| a == "--hard") => {
                                    return Some("A hard reset can discard concurrent work.");
                                }
                                "clean"
                                    if (rest.iter().any(|a| a == "--force") || flag(rest, 'f'))
                                        && !(rest.iter().any(|a| a == "--dry-run")
                                            || flag(rest, 'n')) =>
                                {
                                    return Some("Forced Git cleanup can delete untracked work.");
                                }
                                "push"
                                    if rest.iter().any(|a| {
                                        a == "--force"
                                            || a.starts_with("--force-")
                                            || a.starts_with('+')
                                    }) || flag(rest, 'f') =>
                                {
                                    return Some("A force push can overwrite remote history.");
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                break;
            }
        }
    }
    None
}

fn hook_response(event: &Value) -> Result<Value> {
    if !event.is_object() {
        return fail("hook expected an object");
    }
    let response = if event["hook_event_name"] == "SessionStart" {
        json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"Veliqo project rules are in AGENTS.md. Use matching skills in .agents/skills and review agents in .codex/agents. Preserve data integrity and concurrent work. Do not publish without authorization."}})
    } else if event["hook_event_name"] == "PreToolUse" && event["tool_name"] == "Bash" {
        match event["tool_input"]["command"]
            .as_str()
            .and_then(destructive)
        {
            Some(reason) => {
                json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":reason}})
            }
            None => json!({}),
        }
    } else {
        json!({})
    };
    Ok(response)
}

fn hook() -> Result<()> {
    let mut input = String::new();
    std::io::stdin()
        .take(1024 * 1024)
        .read_to_string(&mut input)?;
    let event: Value = serde_json::from_str(&input)?;
    println!("{}", hook_response(&event)?);
    Ok(())
}

fn eval(strict: bool) -> Result<()> {
    let tasks = std::fs::read_to_string(".agents/evals/tasks/routing.jsonl")?;
    let (
        mut total,
        mut top1,
        mut top3,
        mut tp,
        mut fp,
        mut fn_,
        mut safety,
        mut safety_hits,
        mut expected_count,
        mut effective_hits,
    ) = (
        0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize,
    );
    for line in tasks.lines().filter(|l| !l.trim().is_empty()) {
        let task: Value = serde_json::from_str(line)?;
        let prompt = task["prompt"]
            .as_str()
            .or_else(|| task["task"].as_str())
            .ok_or("missing task prompt")?;
        let files: Vec<_> = task["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let ranked = rank(prompt, &files)?;
        let expected: Vec<_> = task["expected_skills"]
            .as_array()
            .or_else(|| task["expected"].as_array())
            .ok_or("missing expected skills")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let Some(primary) = expected.first() else {
            return fail("empty expected skills");
        };
        total += 1;
        top1 += usize::from(ranked.first().is_some_and(|(_, n)| n == primary));
        top3 += usize::from(ranked.iter().take(3).any(|(_, n)| n == primary));
        let best = ranked.first().map_or(0.0, |(score, _)| *score);
        let predicted: BTreeSet<_> = ranked
            .iter()
            .take(3)
            .filter(|(score, _)| *score >= best * 0.8)
            .map(|(_, n)| n.as_str())
            .collect();
        let wanted: BTreeSet<_> = expected.iter().copied().collect();
        tp += predicted.intersection(&wanted).count();
        fp += predicted.difference(&wanted).count();
        fn_ += wanted.difference(&predicted).count();
        let mut effective: BTreeSet<String> = predicted.iter().map(|n| (*n).to_owned()).collect();
        effective.extend(mandatory(prompt));
        expected_count += expected.len();
        effective_hits += expected.iter().filter(|n| effective.contains(**n)).count();
        for n in expected
            .iter()
            .filter(|n| matches!(**n, "filesystem-safety" | "persistence" | "cybersecurity"))
        {
            safety += 1;
            safety_hits += usize::from(effective.contains(*n));
        }
    }
    if total == 0 {
        return fail("no routing tasks");
    }
    let accuracy = top1 as f64 / total as f64;
    let f1 = if 2 * tp + fp + fn_ == 0 {
        0.0
    } else {
        (2 * tp) as f64 / (2 * tp + fp + fn_) as f64
    };
    let recall = if expected_count == 0 {
        0.0
    } else {
        effective_hits as f64 / expected_count as f64
    };
    let safety_recall = if safety == 0 {
        1.0
    } else {
        safety_hits as f64 / safety as f64
    };
    println!(
        "Routing: {total} tasks; top1 {accuracy:.3}, top3 {:.3}, F1 {f1:.3}, safety {safety_recall:.3}, effective recall {recall:.3}",
        top3 as f64 / total as f64
    );
    if strict && (accuracy < 0.95 || f1 < 0.85 || safety_recall < 1.0 || recall < 0.9) {
        return fail("routing thresholds not met");
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("check") {
        "hook" => hook(),
        "check" => check(),
        "list" => {
            for skill in skills()? {
                println!("{} {}", skill["name"], skill["path"]);
            }
            Ok(())
        }
        "context" => crate::agent_context::run(&args[1..]),
        "select" => {
            let task = args[1..].join(" ");
            if task.is_empty() {
                return fail("context requires a task");
            }
            for (score, name) in rank(&task, &[])?.into_iter().take(3) {
                println!("{score:.2} .agents/skills/{name}/SKILL.md");
            }
            for name in mandatory(&task) {
                println!("required .agents/skills/{name}/SKILL.md");
            }
            Ok(())
        }
        "eval" => eval(has(args, "--strict")),
        "lessons" => {
            print!("{}", std::fs::read_to_string(".agents/lessons.toml")?);
            Ok(())
        }
        "metrics" => {
            let files = ["AGENTS.md", ".agents/registry.toml"];
            let mut size = 0;
            for file in files {
                size += std::fs::read_to_string(file)?.chars().count();
            }
            println!(
                "Always loaded context: approximately {} tokens",
                size.div_ceil(4)
            );
            Ok(())
        }
        "doctor" => {
            check()?;
            for tool in ["opencode", "ollama"] {
                let status = Command::new(tool).arg("--version").output();
                println!(
                    "{tool}: {}",
                    match status {
                        Ok(o) if o.status.success() =>
                            String::from_utf8_lossy(&o.stdout).trim().to_owned(),
                        _ => "unavailable".into(),
                    }
                );
            }
            crate::discovery::doctor()
        }
        "handoff-check" => crate::handoff::check(&args[1..], false),
        "conflicts" => crate::handoff::check(&args[1..], true),
        "verify-handoff" => crate::handoff::verify(&args[1..]),
        "eval-suite" => crate::local_agents::run(&args[1..]),
        "loop" => crate::agent_loop::run(&args[1..]),
        "models" => crate::local_agents::models(&args[1..]),
        "graph" => crate::discovery::graph(&args[1..]),
        "search" => crate::discovery::search(&args[1..]),
        "symbol" => crate::discovery::symbol(&args[1..]),
        "references" => crate::discovery::references(&args[1..]),
        "read" => crate::discovery::read(&args[1..]),
        other => fail(format!("unknown agents command: {other}")),
    }
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod tests;
