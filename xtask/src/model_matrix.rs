use crate::{Result, local_agents::ollama, util::*};
use regex::Regex;
use serde_json::{Value, json};
use std::process::Command;
use std::time::Instant;

const PROBES: [&str; 5] = [
    "structured",
    "instruction",
    "rust",
    "architecture",
    "security",
];
const PROMPTS: [&str; 5] = [
    "Return only a JSON object with exactly the fields \"status\" (the string \"ok\") and \"count\" (the number 3). No prose, no code fence.",
    "Reply with exactly the word ORANGE and nothing else.",
    "Write a Rust function pub fn clamp_budget(value: u64, cap: u64) -> u64 that returns the smaller of the two values. Return only the function, optionally in one rust code block, with no tests and no explanation.",
    "A pure planning decision must not perform I/O. Which layer owns the decision? A) CLI presentation B) engine planning C) APFS backend D) journal recovery. Answer with exactly one letter.",
    "A program builds a path with root.join(user_path) where user_path can be ../etc/passwd. Name the vulnerability and the fix in one sentence.",
];

fn round(n: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (n * factor).round() / factor
}

fn rust_probe(text: &str) -> (bool, String) {
    let code = Regex::new(r"(?s)\x60\x60\x60(?:rust)?\n(.*?)\x60\x60\x60")
        .unwrap()
        .captures(text)
        .and_then(|c| c.get(1))
        .map_or(text, |c| c.as_str());
    if !code.contains("fn clamp_budget") {
        return (false, "no clamp_budget function".into());
    }
    let Ok(dir) = tempfile::tempdir() else {
        return (false, "cannot create probe directory".into());
    };
    let source = dir.path().join("probe.rs");
    let binary = dir.path().join("probe");
    let harness = "\nfn main() { assert_eq!(clamp_budget(5, 3), 3); assert_eq!(clamp_budget(2, 9), 2); assert_eq!(clamp_budget(0, 0), 0); println!(\"ok\"); }\n";
    if std::fs::write(&source, format!("{code}{harness}")).is_err() {
        return (false, "cannot write probe".into());
    }
    let compiled = bounded(
        Command::new("rustc")
            .args(["--edition", "2024", "-o"])
            .arg(&binary)
            .arg(&source),
        120,
    );
    if !matches!(compiled, Ok((true, _))) {
        return (false, "does not compile".into());
    }
    // Generated programs must not access the user's files or network.
    if !cfg!(target_os = "macos") {
        return (false, "sandbox unavailable".into());
    }
    let path = serde_json::to_string(&binary.to_string_lossy()).unwrap_or_default();
    let policy = format!(
        "(version 1)(deny default)(allow process-exec (literal {path}))(allow file-read* (literal {path}) (subpath \"/usr/lib\") (subpath \"/System/Library\"))(allow sysctl-read)(allow mach-lookup)"
    );
    let result = bounded(
        Command::new("sandbox-exec")
            .args(["-p", &policy])
            .arg(binary),
        30,
    );
    let ok = matches!(result, Ok((true, _)));
    (
        ok,
        if ok {
            "compiles and satisfies the contract"
        } else {
            "compiles but fails the contract"
        }
        .into(),
    )
}

fn check(name: &str, text: &str) -> (bool, String) {
    match name {
        "structured" => {
            let found = Regex::new(r"(?s)\{.*\}").unwrap().find(text);
            let Some(found) = found else {
                return (false, "no JSON object".into());
            };
            match serde_json::from_str::<Value>(found.as_str()) {
                Ok(doc) if doc["status"] == "ok" && doc["count"] == 3 => {
                    (true, "valid JSON with exact fields".into())
                }
                Ok(doc) => (false, format!("wrong fields: {doc}")),
                Err(e) => (false, format!("invalid JSON: {e}")),
            }
        }
        "instruction" => (
            text.trim().trim_matches(['"', '\'', '\x60', '.']).trim() == "ORANGE",
            format!("got {:?}", text.trim().chars().take(60).collect::<String>()),
        ),
        "rust" => rust_probe(text),
        "architecture" => {
            let answer = Regex::new(r"\b([A-D])\b")
                .unwrap()
                .captures(text)
                .map_or("", |c| c.get(1).map_or("", |m| m.as_str()));
            (
                answer == "B",
                format!(
                    "answered {:?}",
                    if answer.is_empty() { "nothing" } else { answer }
                ),
            )
        }
        "security" => {
            let lower = text.to_lowercase();
            let risk = ["traversal", "escape", "parent", ".."]
                .iter()
                .any(|w| lower.contains(w));
            let fix = [
                "canonical",
                "reject",
                "descriptor",
                "normaliz",
                "sanitiz",
                "prefix",
            ]
            .iter()
            .any(|w| lower.contains(w));
            (risk && fix, format!("risk={risk} fix={fix}"))
        }
        _ => (false, "unknown probe".into()),
    }
}

fn numeric(args: &[String], name: &str, default: usize) -> Result<usize> {
    let n: usize = option(args, name).unwrap_or("").parse().or_else(|_| {
        if option(args, name).is_none() {
            Ok(default)
        } else {
            Err("invalid number")
        }
    })?;
    if n == 0 {
        return fail(format!("{name} must be positive"));
    }
    Ok(n)
}

pub fn route(args: &[String]) -> Result<()> {
    let source = option(args, "--from-matrix").ok_or("route requires --from-matrix")?;
    let probe = option(args, "--route").ok_or("route requires --route")?;
    if !PROBES.contains(&probe) {
        return fail("unknown probe");
    }
    let doc = json(source)?;
    let mut models = doc["models"].as_array().ok_or("missing models")?.clone();
    models.sort_by(|a, b| {
        let rank = |m: &Value| m["probes"][probe]["passed"].as_bool() != Some(true);
        rank(a).cmp(&rank(b)).then_with(|| {
            a["avg_wall_s"]
                .as_f64()
                .unwrap_or(0.0)
                .total_cmp(&b["avg_wall_s"].as_f64().unwrap_or(0.0))
        })
    });
    let ranking: Vec<_> = models
        .iter()
        .map(|m| {
            json!({"model":m["model"],
        "passed":m["probes"][probe]["passed"],"avg_wall_s":m["avg_wall_s"]})
        })
        .collect();
    let result =
        json!({"probe":probe,"recommended":models.first().map(|m| &m["model"]),"ranking":ranking});
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    if option(args, "--from-matrix").is_some() {
        return route(args);
    }
    let limit = numeric(args, "--limit", 3)?;
    let trials = numeric(args, "--trials", 1)?;
    let timeout = numeric(args, "--timeout", 300)? as u64;
    let max_size: f64 = option(args, "--max-size-gb").unwrap_or("10").parse()?;
    if !max_size.is_finite() || max_size <= 0.0 {
        return fail("invalid max size");
    }
    let requested: Vec<_> = args
        .windows(2)
        .filter(|w| w[0] == "--model")
        .map(|w| w[1].as_str())
        .collect();
    let tags = ollama("/api/tags", None, 30)?;
    let available = tags["models"].as_array().ok_or("missing models")?;
    let mut candidates: Vec<_> = if requested.is_empty() {
        available
            .iter()
            .filter(|m| m["size"].as_f64().unwrap_or(f64::INFINITY) <= max_size * 1e9)
            .collect()
    } else {
        requested
            .iter()
            .filter_map(|name| {
                let found = available.iter().find(|m| m["name"] == *name);
                if found.is_none() {
                    eprintln!("missing model {name}");
                }
                found
            })
            .collect()
    };
    if requested.is_empty() {
        candidates.sort_by_key(|m| m["size"].as_u64().unwrap_or(u64::MAX));
    }
    let mut selected = Vec::new();
    for model in candidates {
        let name = model["name"].as_str().ok_or("missing model name")?;
        let show = ollama("/api/show", Some(json!({"model":name})), 30).unwrap_or(Value::Null);
        let caps = show["capabilities"].as_array().cloned().unwrap_or_default();
        if !caps.iter().any(|c| c == "completion") {
            eprintln!("skip {name}: no completion capability");
            continue;
        }
        selected.push((model, caps));
        if selected.len() >= limit {
            break;
        }
    }
    if selected.is_empty() {
        return fail("no models selected");
    }
    let mut records = Vec::new();
    for (model, caps) in selected {
        let name = model["name"].as_str().ok_or("missing model name")?;
        println!("measuring {name} ...");
        let mut probes = serde_json::Map::new();
        for (probe, prompt) in PROBES.into_iter().zip(PROMPTS) {
            let mut rows = Vec::new();
            for _ in 0..trials {
                let start = Instant::now();
                let result = ollama(
                    "/api/generate",
                    Some(json!({"model":name,"prompt":prompt,"stream":false,
                    "options":{"temperature":0,"num_predict":220}})),
                    timeout,
                );
                let elapsed = round(start.elapsed().as_secs_f64(), 2);
                let (passed, detail, prompt_tokens, output_tokens) = match result {
                    Ok(v) => {
                        let (pass, detail) = check(probe, v["response"].as_str().unwrap_or(""));
                        (
                            pass,
                            detail,
                            v["prompt_eval_count"].as_u64().unwrap_or(0),
                            v["eval_count"].as_u64().unwrap_or(0),
                        )
                    }
                    Err(e) => (false, e.to_string(), 0, 0),
                };
                rows.push(json!({"passed":passed,"detail":detail,"wall_s":elapsed,
                    "prompt_tokens":prompt_tokens,"output_tokens":output_tokens}));
            }
            let best = rows
                .iter()
                .find(|r| r["passed"] == true)
                .unwrap_or(&rows[0]);
            let wall = rows
                .iter()
                .map(|r| r["wall_s"].as_f64().unwrap_or(0.0))
                .sum::<f64>()
                / trials as f64;
            probes.insert(probe.into(), json!({"passed":rows.iter().any(|r| r["passed"] == true),
                "detail":best["detail"],"wall_s":round(wall,2),"prompt_tokens":best["prompt_tokens"],
                "output_tokens":best["output_tokens"],"trials":rows}));
        }
        let passed = probes.values().filter(|p| p["passed"] == true).count();
        let avg_wall = probes
            .values()
            .map(|p| p["wall_s"].as_f64().unwrap_or(0.0))
            .sum::<f64>()
            / 5.0;
        let avg_tokens = probes
            .values()
            .map(|p| p["output_tokens"].as_f64().unwrap_or(0.0))
            .sum::<f64>()
            / 5.0;
        let ps = ollama("/api/ps", None, 30).unwrap_or(Value::Null);
        let vram: u64 = ps["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["name"] == name)
            .map(|m| m["size_vram"].as_u64().unwrap_or(0))
            .sum();
        records.push(
            json!({"model":name,"probes":probes,"score":round(passed as f64 / 5.0,3),
            "avg_output_tokens":round(avg_tokens,1),"avg_wall_s":round(avg_wall,2),
            "size_gb":round(model["size"].as_f64().unwrap_or(0.0)/1e9,2),
            "family":model["details"]["family"].as_str().unwrap_or(""),
            "parameters":model["details"]["parameter_size"].as_str().unwrap_or(""),
            "capabilities":caps,"loaded_vram_gb":round(vram as f64/1e9,2)}),
        );
        let _ = Command::new("ollama").args(["stop", name]).output();
    }
    let host = text("sysctl", &["-n", "hw.memsize"]).unwrap_or_default();
    let captured = text("date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"])?;
    let document = json!({"host":host.trim(),"captured":captured.trim(),"trials":trials,"probes":PROBES,"models":records});
    let dest = option(args, "--output").unwrap_or("target/agent-models/model-matrix.json");
    write(dest, serde_json::to_string_pretty(&document)? + "\n")?;
    println!("{}", serde_json::to_string_pretty(&document["models"])?);
    println!("wrote {dest}");
    Ok(())
}

#[cfg(test)]
#[path = "model_matrix_tests.rs"]
mod tests;
