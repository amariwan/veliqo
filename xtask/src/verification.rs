use crate::{Result, publication, util::*};
use regex::Regex;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

fn isolated(args: &[String]) -> Result<()> {
    let args = args.strip_prefix(&["--".into()]).unwrap_or(args);
    let (program, rest) = args.split_first().ok_or("isolated requires a command")?;
    let dir = tempfile::tempdir()?;
    let status = Command::new(program)
        .args(rest)
        .env("VELIQO_CACHE_DIR", dir.path().join("cache"))
        .status()?;
    forward_status(status)
}

fn mutation(args: &[String]) -> Result<()> {
    let args = args.strip_prefix(&["--".into()]).unwrap_or(args);
    if args.first().map(String::as_str) != Some("cargo")
        || args.get(1).map(String::as_str) != Some("mutants")
        || has(args, "--in-place")
    {
        return fail("mutation requires cargo mutants without --in-place");
    }
    let mut command = args.to_vec();
    let output_index = command
        .iter()
        .position(|arg| arg == "--output")
        .map(|index| index + 1)
        .filter(|&index| index < command.len())
        .ok_or("mutation requires --output")?;
    let absolute = crate::util::root().join(&command[output_index]);
    command[output_index] = absolute.to_string_lossy().into_owned();
    let workspace = tempfile::tempdir()?;
    publication::copy_for_mutation(&crate::util::root(), workspace.path())?;
    let state = tempfile::tempdir()?;
    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(workspace.path())
        .env_remove("CARGO_TARGET_DIR")
        .env("VELIQO_CACHE_DIR", state.path().join("cache"))
        .status()?;
    forward_status(status)
}

fn sbom(args: &[String]) -> Result<()> {
    let dest = option(args, "--output").ok_or("sbom requires --output")?;
    let tmp = tempfile::tempdir()?;
    for name in publication::names()?.into_iter().filter(|n| {
        publication::public(n)
            && (matches!(
                n.as_str(),
                "Cargo.toml" | "Cargo.lock" | "LICENSE" | "rust-toolchain.toml"
            ) || n.starts_with(".cargo/")
                || n.starts_with("crates/")
                || n.starts_with("xtask/"))
    }) {
        let (data, _) = publication::read_at(&root(), &name)?;
        write(tmp.path().join(name), data)?;
    }
    let status = Command::new("cargo")
        .current_dir(tmp.path())
        .args([
            "cyclonedx",
            "--manifest-path",
            "crates/cli/Cargo.toml",
            "--all",
            "--all-features",
            "--target",
            "all",
            "--format",
            "json",
            "--spec-version",
            "1.5",
            "--override-filename",
            "veliqo-trust-sbom",
            "--quiet",
        ])
        .status()?;
    if !status.success() {
        return fail("cargo cyclonedx failed");
    }
    let generated = tmp.path().join("crates/cli/veliqo-trust-sbom.json");
    let source = std::fs::read_to_string(generated)?;
    // Cargo emits canonical file URLs (on macOS, /var resolves to /private/var).
    let uri = format!("file://{}", tmp.path().canonicalize()?.display());
    let mut bom: Value = serde_json::from_str(&source.replace(&uri, "file:///veliqo-workspace"))?;
    if bom["bomFormat"] != "CycloneDX" || bom["components"].as_array().is_none_or(Vec::is_empty) {
        return fail("invalid CycloneDX output");
    }
    let object = bom.as_object_mut().ok_or("invalid CycloneDX document")?;
    object.remove("serialNumber");
    if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("timestamp");
    }
    write(dest, serde_json::to_string_pretty(&bom)? + "\n")?;
    println!("SBOM: {dest}");
    Ok(())
}

fn coverage(args: &[String]) -> Result<()> {
    let dir = Path::new(option(args, "--output").ok_or("coverage requires --output")?);
    std::fs::create_dir_all(dir)?;
    let raw = dir.join("llvm-coverage.json");
    let state = tempfile::tempdir()?;
    let status = Command::new("cargo")
        .args([
            "llvm-cov",
            "--workspace",
            "--all-features",
            "--locked",
            "--branch",
            "--json",
            "--output-path",
        ])
        .arg(&raw)
        .env("VELIQO_CACHE_DIR", state.path().join("cache"))
        .status()?;
    if !status.success() {
        return fail("LLVM coverage failed");
    }
    crate::coverage::gate(&raw, &dir.join("critical-branches.json"), false)
}

fn formal(args: &[String]) -> Result<()> {
    const URL: &str = "https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar";
    const SHA: &str = "b6cd3c359d6b9f5ee8af6699fb8e0e87606cbbff644954fbe79fd8f4b68da6f7";
    let jar = Path::new("target/veliqo-tools/tla2tools.jar");
    if !jar.is_file() || sha256(&std::fs::read(jar)?) != SHA {
        let dir = tempfile::tempdir()?;
        let download = dir.path().join("tla2tools.jar");
        let status = Command::new("curl")
            .args([
                "--proto",
                "=https",
                "--tlsv1.2",
                "--fail",
                "--location",
                "--max-time",
                "120",
                "--output",
            ])
            .arg(&download)
            .arg(URL)
            .status()?;
        if !status.success() {
            return fail("TLA+ checker download failed");
        }
        let bytes = std::fs::read(download)?;
        if sha256(&bytes) != SHA {
            return fail("TLA+ checker checksum mismatch");
        }
        write(jar, bytes)?;
    }
    let dir = Path::new("verification/tla");
    let mut specs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "tla")
            && !path.to_string_lossy().contains("_TTrace_")
        {
            specs.push(path);
        }
    }
    specs.sort();
    if specs.is_empty() {
        return fail("no TLA+ specifications");
    }
    let re = Regex::new(r"(\d+) states generated, (\d+) distinct states found")?;
    let mut results = Vec::new();
    let mut passed = true;
    for spec in specs {
        let stem = spec
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid spec")?;
        let mut configs = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "cfg")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with(stem))
            {
                configs.push(path);
            }
        }
        configs.sort();
        if configs.is_empty() {
            return fail(format!("no config for {stem}"));
        }
        for config in configs {
            let work = tempfile::tempdir()?;
            let spec_name = spec
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid spec")?;
            let cfg_name = config
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid config")?;
            // TLC creates state files; keep them out of the source tree.
            let output = Command::new("java")
                .args(["-XX:+UseParallelGC", "-jar"])
                .arg(root().join(jar))
                .args(["-workers", "2", "-cleanup", "-metadir"])
                .arg(work.path())
                .args(["-config", cfg_name, spec_name])
                .current_dir(dir)
                .output()?;
            let log = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let ok = output.status.success() && log.contains("No error has been found");
            passed &= ok;
            let states = re.captures(&log).map(|c| {
                (
                    c[1].parse::<u64>().unwrap_or(0),
                    c[2].parse::<u64>().unwrap_or(0),
                )
            });
            println!(
                "{spec_name} [{cfg_name}]: {}",
                if ok { "verified" } else { "failed" }
            );
            if !ok {
                eprintln!(
                    "{}",
                    log.chars()
                        .rev()
                        .take(12000)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>()
                );
            }
            results.push(json!({"spec":spec_name,"config":cfg_name,"status":if ok {"verified"} else {"failed"},
                "exit_code":output.status.code(),"states_generated":states.map(|s| s.0),
                "distinct_states":states.map(|s| s.1),"spec_sha256":sha256(&std::fs::read(&spec)?),
                "config_sha256":sha256(&std::fs::read(&config)?),"checker_sha256":SHA}));
        }
    }
    let result =
        json!({"schema":1,"checker":{"url":URL,"sha256":SHA},"results":results,"passed":passed});
    if let Some(dest) = option(args, "--output") {
        write(dest, serde_json::to_string_pretty(&result)? + "\n")?;
    }
    if !passed {
        return fail("TLA+ verification failed");
    }
    Ok(())
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    match command {
        "isolated" => isolated(args),
        "mutation" => mutation(args),
        "sbom" => sbom(args),
        "coverage" => coverage(args),
        "coverage-gate" => {
            let report = args.first().ok_or("coverage-gate requires a report")?;
            let dest = option(args, "--output").ok_or("coverage-gate requires --output")?;
            crate::coverage::gate(
                Path::new(report),
                Path::new(dest),
                has(args, "--require-full"),
            )
        }
        "safety-mutants" => crate::safety_tools::mutants(args),
        "safety-fuzz" => crate::safety_tools::fuzz(args),
        "safety-fuzz-shards" => crate::safety_tools::shards(args),
        "safety-verus" => crate::safety_tools::verus(args),
        "safety-bench" => crate::safety_bench::run(args),
        "safety-source-digest" => crate::safety_tools::source_digest(args),
        "formal" => formal(args),
        other => fail(format!("unknown verification command: {other}")),
    }
}
