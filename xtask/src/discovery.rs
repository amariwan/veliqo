//! Project-local code discovery: the Graphify graph lifecycle, fast exact
//! search, compact reads and measured context metrics. Everything here is an
//! adapter over local tools; no discovery state leaves the repository.

use crate::{Result, util::*};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const GRAPH: &str = "graphify-out/graph.json";
const MANIFEST: &str = "graphify-out/manifest.json";
const MARKER: &str = "graphify-out/.veliqo-build.json";
const SCHEMA: u64 = 1;
const TOKEN_DIVISOR: usize = 4;
const DEFAULT_BUDGET: &str = "800";

// Never index or leak these into the graph.
const EXCLUDED: &[&str] = &[
    "target/",
    ".git/",
    "graphify-out/",
    ".publication/",
    "node_modules/",
    "dist/",
    ".codex/",
    ".config/",
    "raw/",
    ".cargo-cache/",
];

fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(TOKEN_DIVISOR)
}

fn has_tool(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn capture(program: &str, args: &[&str], seconds: u64) -> Result<Option<(bool, String)>> {
    if !has_tool(program) {
        return Ok(None);
    }
    let mut command = Command::new(program);
    command.args(args);
    Ok(Some(bounded(&mut command, seconds)?))
}

fn mtime_secs(path: &Path) -> Option<f64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64())
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn age(seconds: f64) -> String {
    if seconds < 90.0 {
        format!("{seconds:.0}s")
    } else if seconds < 5400.0 {
        format!("{:.0}m", seconds / 60.0)
    } else {
        format!("{:.1}h", seconds / 3600.0)
    }
}

fn manifest() -> Result<Option<Value>> {
    match std::fs::read_to_string(MANIFEST) {
        Ok(text) => Ok(serde_json::from_str::<Value>(&text)
            .ok()
            .filter(Value::is_object)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn marker() -> Option<Value> {
    std::fs::read_to_string(MARKER)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

/// Entries whose recorded mtime no longer matches the working tree. Pure so
/// the classification is testable without touching files.
fn stale_entries(manifest: &Value, stat: &dyn Fn(&str) -> Option<f64>) -> Vec<String> {
    let mut stale = Vec::new();
    let Some(files) = manifest.as_object() else {
        return vec!["manifest is not an object".into()];
    };
    if files.is_empty() {
        return vec!["manifest is empty".into()];
    }
    for (path, entry) in files {
        match (stat(path), entry.get("mtime").and_then(Value::as_f64)) {
            (None, _) => stale.push(format!("{path} (missing)")),
            (Some(current), Some(recorded)) if (current - recorded).abs() > 1.0 => {
                stale.push(format!("{path} (modified)"));
            }
            (Some(_), None) => stale.push(format!("{path} (unrecorded)")),
            _ => {}
        }
    }
    stale.sort();
    stale
}

fn unindexed_files(manifest: &Value) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Some(files) = manifest.as_object() else {
        return Vec::new();
    };
    let indexed: BTreeSet<&str> = files.keys().map(String::as_str).collect();
    // Only file kinds the index already contains can make it stale. Optional
    // extractors (for example SQL) are absent until installed, and an absent
    // extractor must not hold the graph in a permanent stale state.
    let extensions: BTreeSet<&str> = files
        .keys()
        .filter_map(|path| Path::new(path).extension().and_then(|e| e.to_str()))
        .collect();
    let mut extra = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        // Modified tracked files are covered by the manifest mtimes; only new,
        // untracked files can be absent from the index.
        if !line.starts_with("?? ") {
            continue;
        }
        let path = line.get(3..).unwrap_or("").trim();
        let extension = Path::new(path).extension().and_then(|e| e.to_str());
        if !path.is_empty()
            && !indexed.contains(path)
            && extension.is_some_and(|extension| extensions.contains(extension))
            && Path::new(path).is_file()
        {
            extra.push(path.to_owned());
        }
    }
    extra
}

/// missing | stale | fresh | unknown. Unknown means the index cannot prove its
/// own state, so callers fall back to exact search instead of trusting it.
fn freshness() -> Result<&'static str> {
    if !Path::new(GRAPH).is_file() {
        return Ok("missing");
    }
    let Some(manifest) = manifest()? else {
        return Ok("unknown");
    };
    if !stale_entries(&manifest, &|path| mtime_secs(Path::new(path))).is_empty() {
        return Ok("stale");
    }
    if !unindexed_files(&manifest).is_empty() {
        return Ok("stale");
    }
    Ok("fresh")
}

fn stats(path: &str) -> Result<(usize, usize, u64)> {
    let graph = json(path)?;
    let nodes = graph["nodes"].as_array().map_or(0, Vec::len);
    let links = graph["links"]
        .as_array()
        .or_else(|| graph["edges"].as_array())
        .map_or(0, Vec::len);
    Ok((nodes, links, std::fs::metadata(path)?.len()))
}

fn revision() -> Option<String> {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn write_marker(elapsed_ms: u128) -> Result<()> {
    let bytes = std::fs::read(GRAPH)?;
    let graph: Value = serde_json::from_slice(&bytes)?;
    let marker = json!({
        "schema": SCHEMA,
        "graph_sha256": sha256(&bytes),
        "nodes": graph["nodes"].as_array().map_or(0, Vec::len),
        "links": graph["links"].as_array().map_or(0, Vec::len),
        "bytes": bytes.len(),
        "built_at": mtime_secs(Path::new(GRAPH)).unwrap_or_else(now_secs),
        "elapsed_ms": elapsed_ms,
        "revision": revision(),
    });
    write(MARKER, serde_json::to_string_pretty(&marker)? + "\n")
}

fn report() -> Result<()> {
    let state = freshness()?;
    let (nodes, links, bytes) = if Path::new(GRAPH).is_file() {
        stats(GRAPH)?
    } else {
        (0, 0, 0)
    };
    let marker = marker();
    let built = marker
        .as_ref()
        .and_then(|m| m["built_at"].as_f64())
        .or_else(|| mtime_secs(Path::new(GRAPH)));
    println!(
        "Graph: {GRAPH} ({nodes} nodes, {links} links, {} KiB)",
        bytes / 1024
    );
    println!(
        "State: {state}{}",
        built
            .map(|time| format!(" (built {} ago)", age(now_secs() - time)))
            .unwrap_or_default()
    );
    if let Some(ms) = marker.as_ref().and_then(|m| m["elapsed_ms"].as_u64()) {
        println!("Last index run: {:.1}s", ms as f64 / 1000.0);
    }
    Ok(())
}

fn require_graphify() -> Result<()> {
    if !has_tool("graphify") {
        return fail("graphify is unavailable; use `just search` or install graphify");
    }
    Ok(())
}

fn build(args: &[String]) -> Result<()> {
    require_graphify()?;
    let start = Instant::now();
    let mut command = Command::new("graphify");
    command.arg(".").arg("--code-only");
    if has(args, "--force") {
        command.arg("--force");
    }
    let (ok, output) = bounded(&mut command, 1800)?;
    print!("{output}");
    if !ok {
        return fail("graphify build failed");
    }
    write_marker(start.elapsed().as_millis())?;
    report()
}

fn update(args: &[String]) -> Result<()> {
    if !Path::new(GRAPH).is_file() {
        return build(args);
    }
    require_graphify()?;
    let start = Instant::now();
    let mut command = Command::new("graphify");
    command.args(["update", "."]);
    if has(args, "--force") {
        command.arg("--force");
    }
    let (ok, output) = bounded(&mut command, 1800)?;
    print!("{output}");
    if !ok {
        return fail("graphify update failed");
    }
    write_marker(start.elapsed().as_millis())?;
    report()
}

fn sync(args: &[String]) -> Result<()> {
    match freshness()? {
        "fresh" => report(),
        "stale" => update(args),
        _ => build(args),
    }
}

fn status(args: &[String]) -> Result<()> {
    let state = freshness()?;
    let (nodes, links, bytes) = if Path::new(GRAPH).is_file() {
        stats(GRAPH)?
    } else {
        (0, 0, 0)
    };
    let marker = marker();
    if has(args, "--json") {
        println!(
            "{}",
            json!({
                "state": state,
                "graph": GRAPH,
                "exists": Path::new(GRAPH).is_file(),
                "nodes": nodes,
                "links": links,
                "bytes": bytes,
                "built_at": marker.as_ref().and_then(|m| m["built_at"].as_f64()),
                "last_elapsed_ms": marker.as_ref().and_then(|m| m["elapsed_ms"].as_u64()),
                "revision": marker.as_ref().and_then(|m| m["revision"].as_str()),
            })
        );
    } else {
        report()?;
    }
    if has(args, "--check") && state != "fresh" {
        return fail(format!("graph index is {state}"));
    }
    Ok(())
}

fn source_violation(path: &str) -> Option<&'static str> {
    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Some("absolute or escaping path");
    }
    if EXCLUDED.iter().any(|prefix| path.starts_with(prefix)) {
        return Some("excluded directory");
    }
    let base = path.rsplit('/').next().unwrap_or(path);
    let sensitive = base == ".env"
        || (base.starts_with(".env.") && !matches!(base, ".env.example" | ".env.template"))
        || [".pem", ".key", ".keystore", ".p12"]
            .iter()
            .any(|suffix| base.ends_with(suffix))
        || ((base.starts_with("credentials") || base.starts_with("secrets"))
            && base.ends_with(".json"));
    sensitive.then_some("sensitive file")
}

fn violations(graph: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let sources = graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| node["source_file"].as_str())
        .chain(
            graph["links"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|link| link["source_file"].as_str()),
        );
    for source in sources {
        if let Some(reason) = source_violation(source) {
            found.insert(format!("{reason}: {source}"));
        }
    }
    found
}

fn ignored(path: &str) -> Option<bool> {
    Command::new("git")
        .args(["check-ignore", "-q", path])
        .status()
        .ok()
        .map(|status| status.success())
}

fn validate(args: &[String]) -> Result<()> {
    let path = option(args, "--graph").unwrap_or(GRAPH);
    if !Path::new(path).is_file() {
        return fail(format!("missing graph: {path}"));
    }
    let graph = json(path)?;
    if graph["nodes"]
        .as_array()
        .is_none_or(|nodes| nodes.is_empty())
    {
        return fail("graph has no nodes");
    }
    let found = violations(&graph);
    if !found.is_empty() {
        for violation in &found {
            eprintln!("indexed: {violation}");
        }
        return fail(format!(
            "{} excluded or sensitive source(s) indexed",
            found.len()
        ));
    }
    if path == GRAPH {
        if let Some(marker) = marker() {
            let hash = sha256(&std::fs::read(path)?);
            if marker["graph_sha256"].as_str() != Some(hash.as_str()) {
                eprintln!(
                    "warning: graph changed outside the task runner; run `just graph-update`"
                );
            }
        }
        if ignored(GRAPH) == Some(false) {
            if has(args, "--strict") {
                return fail("generated graph is not gitignored");
            }
            eprintln!("warning: generated graph is not gitignored");
        }
        if has(args, "--strict") {
            let state = freshness()?;
            if state != "fresh" {
                return fail(format!("graph index is {state}"));
            }
        }
    }
    let (nodes, links, bytes) = stats(path)?;
    println!(
        "Graph valid: {nodes} nodes, {links} links, {} KiB",
        bytes / 1024
    );
    Ok(())
}

/// Called by `agents check` so a committed graph cannot smuggle in private
/// paths. Skipped when no graph exists (for example a clean CI checkout).
pub fn check_if_present() -> Result<()> {
    if !Path::new(GRAPH).is_file() {
        return Ok(());
    }
    let graph = json(GRAPH)?;
    if graph["nodes"]
        .as_array()
        .is_none_or(|nodes| nodes.is_empty())
    {
        return fail("empty graph index");
    }
    let found = violations(&graph);
    if !found.is_empty() {
        return fail(format!(
            "graph indexes excluded or sensitive files: {found:?}"
        ));
    }
    Ok(())
}

fn keyword_pattern(question: &str) -> String {
    const STOP: &str = "a an and are as at be by can do does for from how in into is it its of on or the this to what where which with without";
    let lower = question.to_ascii_lowercase();
    let mut words: Vec<&str> = Vec::new();
    for word in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        if word.len() >= 4
            && !STOP.split_whitespace().any(|stop| stop == word)
            && !words.contains(&word)
        {
            words.push(word);
        }
    }
    if words.is_empty() {
        regex::escape(question)
    } else {
        words
            .iter()
            .map(|word| regex::escape(word))
            .collect::<Vec<_>>()
            .join("|")
    }
}

fn positional(args: &[String], valued: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
        } else if arg.starts_with('-') {
            skip = valued.contains(&arg.as_str());
        } else {
            out.push(arg.clone());
        }
    }
    out
}

fn print_capped(output: &str, limit: usize) {
    let mut lines = output.lines();
    for line in lines.by_ref().take(limit) {
        println!("{line}");
    }
    let remaining = lines.count();
    if remaining > 0 {
        println!("... {remaining} more line(s) suppressed (raise --limit)");
    }
}

fn search_pattern(pattern: &str, args: &[String], limit: usize) -> Result<()> {
    let mut rg_args: Vec<String> = [
        "--line-number",
        "--no-heading",
        "--color",
        "never",
        "--max-columns",
        "240",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    if has(args, "--literal") {
        rg_args.push("--fixed-strings".into());
    }
    for flag in ["--glob", "--type"] {
        if let Some(value) = option(args, flag) {
            rg_args.push(flag.into());
            rg_args.push(value.into());
        }
    }
    rg_args.push("--".into());
    rg_args.push(pattern.to_owned());
    let refs: Vec<&str> = rg_args.iter().map(String::as_str).collect();
    if let Some((_, output)) = capture("rg", &refs, 60)? {
        print_capped(&output, limit);
        return Ok(());
    }
    if let Some((_, output)) = capture("git", &["grep", "-n", "--", pattern], 60)? {
        print_capped(&output, limit);
        return Ok(());
    }
    if let Some((_, output)) = capture(
        "grep",
        &[
            "-rn",
            "-E",
            "--exclude-dir=target",
            "--exclude-dir=.git",
            "--exclude-dir=graphify-out",
            "--",
            pattern,
            ".",
        ],
        60,
    )? {
        print_capped(&output, limit);
        return Ok(());
    }
    fail("no search tool available (rg, git grep, grep)")
}

fn limit(args: &[String], default: usize) -> Result<usize> {
    let limit = option(args, "--limit").map_or(Ok(default), str::parse)?;
    if limit == 0 {
        return fail("--limit must be positive");
    }
    Ok(limit)
}

pub fn search(args: &[String]) -> Result<()> {
    let pattern = positional(args, &["--glob", "--type", "--limit"]).join(" ");
    if pattern.is_empty() {
        return fail("search requires a pattern");
    }
    search_pattern(&pattern, args, limit(args, 80)?)
}

pub fn symbol(args: &[String]) -> Result<()> {
    let name = positional(args, &["--glob", "--type", "--limit"]).join(" ");
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
    {
        return fail("symbol requires an identifier");
    }
    let pattern = format!(
        r"\b(fn|struct|enum|trait|union|type|mod|const|static|macro_rules!)\s+{name}\b|impl[^{{]*\b{name}\b"
    );
    search_pattern(&pattern, args, limit(args, 40)?)
}

pub fn references(args: &[String]) -> Result<()> {
    let name = positional(args, &["--glob", "--type", "--limit"]).join(" ");
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
    {
        return fail("references requires an identifier");
    }
    search_pattern(&format!(r"\b{name}\b"), args, limit(args, 60)?)
}

fn safe_path(path: &str) -> Result<&Path> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return fail("expected a safe relative path");
    }
    Ok(path)
}

fn read_range(file: &str, range: &str, limit: usize) -> Result<()> {
    let (start, end) = range.split_once(':').ok_or("lines must be START:END")?;
    let start: usize = start.parse()?;
    let end: usize = end.parse()?;
    if start == 0 || end < start {
        return fail("invalid line range");
    }
    let text = std::fs::read_to_string(safe_path(file)?)?;
    for (index, line) in text
        .lines()
        .enumerate()
        .skip(start - 1)
        .take(end - start + 1)
        .take(limit)
    {
        println!("{}: {line}", index + 1);
    }
    Ok(())
}

pub fn read(args: &[String]) -> Result<()> {
    let file = positional(args, &["--lines", "--limit", "--level", "--head-lines"])
        .first()
        .cloned()
        .ok_or("read requires a file")?;
    safe_path(&file)?;
    let limit = limit(args, 200)?;
    if let Some(range) = option(args, "--lines") {
        return read_range(&file, range, limit);
    }
    if has_tool("rtk") {
        let mut command = Command::new("rtk");
        command.args(["read", &file, "-n"]);
        if let Some(level) = option(args, "--level") {
            command.args(["--level", level]);
        }
        if let Some(head) = option(args, "--head-lines") {
            command.args(["--head-lines", head]);
        }
        if let Ok((true, output)) = bounded(&mut command, 60) {
            print_capped(&output, limit);
            return Ok(());
        }
    }
    read_range(&file, "1:2000", limit)
}

fn query(args: &[String]) -> Result<()> {
    let question = positional(
        args,
        &["--budget", "--depth", "--graph", "--context", "--seed"],
    )
    .join(" ");
    if question.is_empty() {
        return fail("graph query requires a question");
    }
    let managed = option(args, "--graph").is_none();
    let state = if managed { freshness()? } else { "external" };
    if managed && state != "fresh" && !has(args, "--no-fallback") {
        eprintln!("graph: {state}; falling back to ripgrep");
        return search_pattern(&keyword_pattern(&question), &[], 60);
    }
    require_graphify()?;
    let mut command = Command::new("graphify");
    command.args(["query", &question]);
    if option(args, "--budget").is_none() {
        command.args(["--budget", DEFAULT_BUDGET]);
    }
    for flag in ["--budget", "--depth", "--graph", "--context", "--seed"] {
        if let Some(value) = option(args, flag) {
            command.arg(flag).arg(value);
        }
    }
    for flag in ["--dfs", "--no-tests"] {
        if has(args, flag) {
            command.arg(flag);
        }
    }
    let status = command.status()?;
    if !status.success() {
        return fail(format!("graphify query failed ({status})"));
    }
    Ok(())
}

fn hooks(args: &[String]) -> Result<()> {
    require_graphify()?;
    let action = args.first().map(String::as_str).unwrap_or("status");
    if !["install", "uninstall", "status"].contains(&action) {
        return fail("hooks expects install, uninstall or status");
    }
    run("graphify", &["hook", action])
}

fn benchmark() -> Result<()> {
    require_graphify()?;
    let mut command = Command::new("graphify");
    command.arg("benchmark");
    let (ok, output) = bounded(&mut command, 300)?;
    print!("{output}");
    if !ok {
        return fail("graphify benchmark failed");
    }
    Ok(())
}

fn benchmark_reduction() -> Option<f64> {
    let mut command = Command::new("graphify");
    command.arg("benchmark");
    let (ok, output) = bounded(&mut command, 300).ok()?;
    if !ok {
        return None;
    }
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix("Reduction:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.trim_end_matches('x').parse().ok())
}

struct Probe {
    query: &'static str,
    expected: &'static str,
}

const PROBES: &[Probe] = &[
    Probe {
        query: "file identity revalidation before mutation",
        expected: "crates/apfs/src/replace.rs",
    },
    Probe {
        query: "sqlite journal transaction durability",
        expected: "crates/persistence",
    },
    Probe {
        query: "agent skill routing activation registry",
        expected: "xtask/src/agents.rs",
    },
    Probe {
        query: "destructive shell command hook guard",
        expected: "xtask/src/agents.rs",
    },
    Probe {
        query: "chunk plan digest merkle",
        expected: "crates/core/src/chunking.rs",
    },
    Probe {
        query: "safety kernel certificate budget",
        expected: "crates/domain/src/safety.rs",
    },
];

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn probe(probe: &Probe) -> Value {
    let start = Instant::now();
    let mut command = Command::new("graphify");
    command.args(["query", probe.query, "--budget", DEFAULT_BUDGET]);
    let graph_output = bounded(&mut command, 120)
        .map(|(_, output)| output)
        .unwrap_or_default();
    let graph_ms = millis(start);

    let pattern = keyword_pattern(probe.query);
    let start = Instant::now();
    let rg_output = capture("rg", &["-l", "-i", "--", &pattern], 60)
        .ok()
        .flatten()
        .map(|(_, output)| output.lines().take(20).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    let rg_ms = millis(start);

    let start = Instant::now();
    let read = std::fs::read_to_string(probe.expected)
        .map(|text| text.lines().take(120).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    let read_ms = millis(start);
    drop(read);

    json!({
        "query": probe.query,
        "expected": probe.expected,
        "graph_ms": graph_ms,
        "graph_tokens": tokens(&graph_output),
        "graph_hit": graph_output.contains(probe.expected),
        "rg_ms": rg_ms,
        "rg_tokens": tokens(&rg_output),
        "rg_hit": rg_output.contains(probe.expected),
        "task_graph_ms": graph_ms + read_ms,
        "task_rg_ms": rg_ms + read_ms,
    })
}

fn average(results: &[Value], key: &str) -> f64 {
    if results.is_empty() {
        return 0.0;
    }
    results
        .iter()
        .filter_map(|result| result[key].as_f64())
        .sum::<f64>()
        / results.len() as f64
}

fn hits(results: &[Value], key: &str) -> f64 {
    if results.is_empty() {
        return 0.0;
    }
    results
        .iter()
        .filter(|result| result[key].as_bool() == Some(true))
        .count() as f64
        / results.len() as f64
}

fn ratio(baseline: f64, candidate: f64) -> f64 {
    if candidate <= 0.0 {
        0.0
    } else {
        (baseline / candidate * 100.0).round() / 100.0
    }
}

fn corpus_tokens() -> Option<usize> {
    let manifest = manifest().ok()??;
    let files = manifest.as_object()?;
    let mut bytes = 0u64;
    for path in files.keys() {
        if let Ok(metadata) = std::fs::metadata(path) {
            bytes += metadata.len();
        }
    }
    Some((bytes as usize).div_ceil(TOKEN_DIVISOR))
}

fn metrics(args: &[String]) -> Result<()> {
    if !Path::new(GRAPH).is_file() {
        return fail("no graph index; run `just graph` first");
    }
    let state_before = freshness()?;
    let sync_ms = if has(args, "--no-sync") {
        None
    } else {
        require_graphify()?;
        let start = Instant::now();
        let mut command = Command::new("graphify");
        command.args(["update", "."]);
        let (ok, _) = bounded(&mut command, 600)?;
        if !ok {
            return fail("graphify update failed");
        }
        let elapsed = start.elapsed().as_millis();
        write_marker(elapsed)?;
        Some(elapsed)
    };
    let state = freshness()?;
    let (nodes, links, bytes) = stats(GRAPH)?;
    let reduction = benchmark_reduction();
    let results: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = PROBES
            .iter()
            .map(|probe| scope.spawn(move || self::probe(probe)))
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });

    let graph_tokens = average(&results, "graph_tokens");
    let rg_tokens = average(&results, "rg_tokens");
    let corpus = corpus_tokens().unwrap_or(0) as f64;
    let summary = json!({
        "avg_graph_ms": average(&results, "graph_ms"),
        "avg_rg_ms": average(&results, "rg_ms"),
        "avg_graph_tokens": graph_tokens,
        "avg_rg_tokens": rg_tokens,
        "naive_corpus_tokens": corpus,
        "token_reduction_vs_rg": ratio(rg_tokens, graph_tokens),
        "context_reduction_vs_corpus": ratio(corpus, graph_tokens),
        "rg_context_reduction_vs_corpus": ratio(corpus, rg_tokens),
        "retrieval_accuracy_graph": hits(&results, "graph_hit"),
        "retrieval_accuracy_rg": hits(&results, "rg_hit"),
        "task_graph_ms": average(&results, "task_graph_ms"),
        "task_rg_ms": average(&results, "task_rg_ms"),
    });
    let output = json!({
        "schema": SCHEMA,
        "generated_at": now_secs(),
        "methodology": {
            "graph": "graphify query --budget 800",
            "rg": "rg -l -i over keyword alternation, first 20 files (locate only)",
            "corpus": "sum of indexed file bytes / 4",
            "task_time": "query plus reading the expected file (120 lines)",
        },
        "graph": {"state": state, "state_before_sync": state_before, "nodes": nodes, "links": links, "bytes": bytes},
        "indexing": {"incremental_sync_ms": sync_ms, "benchmark_token_reduction": reduction},
        "queries": results,
        "summary": summary,
    });
    let path = option(args, "--output").unwrap_or("target/agent-discovery/metrics.json");
    write(path, serde_json::to_string_pretty(&output)? + "\n")?;
    println!("Discovery metrics: {path}");
    println!(
        "  query: graph {:.1} ms / {:.0} tok | rg {:.1} ms / {:.0} tok",
        summary["avg_graph_ms"].as_f64().unwrap_or(0.0),
        graph_tokens,
        summary["avg_rg_ms"].as_f64().unwrap_or(0.0),
        rg_tokens,
    );
    println!(
        "  context vs {corpus:.0} tok corpus: graph {:.1}x | rg {:.1}x (rg/graph {:.2}x)",
        summary["context_reduction_vs_corpus"]
            .as_f64()
            .unwrap_or(0.0),
        summary["rg_context_reduction_vs_corpus"]
            .as_f64()
            .unwrap_or(0.0),
        summary["token_reduction_vs_rg"].as_f64().unwrap_or(0.0),
    );
    println!(
        "  accuracy: graph {:.2} | rg {:.2} | task time: graph {:.1} ms | rg {:.1} ms",
        summary["retrieval_accuracy_graph"].as_f64().unwrap_or(0.0),
        summary["retrieval_accuracy_rg"].as_f64().unwrap_or(0.0),
        summary["task_graph_ms"].as_f64().unwrap_or(0.0),
        summary["task_rg_ms"].as_f64().unwrap_or(0.0),
    );
    Ok(())
}

pub fn doctor() -> Result<()> {
    for tool in ["graphify", "rg", "rtk", "fd", "serena"] {
        println!(
            "{tool}: {}",
            if has_tool(tool) {
                "available"
            } else {
                "unavailable (fallback in use)"
            }
        );
    }
    if Path::new(GRAPH).is_file() {
        report()?;
    } else {
        println!("Graph: not built (run `just graph`)");
    }
    Ok(())
}

pub fn graph(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("status") {
        "build" => build(&args[1..]),
        "update" => update(&args[1..]),
        "sync" => sync(&args[1..]),
        "status" => status(&args[1..]),
        "validate" | "check" => validate(&args[1..]),
        "query" | "ask" => query(&args[1..]),
        "benchmark" | "bench" => benchmark(),
        "metrics" => metrics(&args[1..]),
        "hooks" => hooks(&args[1..]),
        // Backwards compatible: `agents graph "question"` is a query.
        _ => query(args),
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
