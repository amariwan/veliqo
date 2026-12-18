use crate::{Result, util::*};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn number(args: &[String], name: &str, default: u32) -> Result<u32> {
    let n = option(args, name)
        .map(str::parse)
        .transpose()?
        .unwrap_or(default);
    if n == 0 {
        return fail(format!("{name} must be positive"));
    }
    Ok(n)
}

fn files(root: &Path, relative: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let path = relative.join(entry.file_name());
        if path.file_name().is_some_and(|s| s == "target") {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return fail(format!("symbolic source: {}", path.display()));
        }
        if kind.is_dir() {
            files(root, &path, out)?;
        } else if kind.is_file() {
            out.push(path);
        } else {
            return fail("nonregular source");
        }
    }
    Ok(())
}

fn source_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut list = Vec::new();
    files(root, Path::new("crates"), &mut list)?;
    files(root, Path::new("xtask"), &mut list)?;
    list.sort();
    let mut inputs = vec!["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];
    if root.join(".cargo/config.toml").is_file() {
        inputs.push(".cargo/config.toml");
    }
    list.splice(0..0, inputs.into_iter().map(PathBuf::from));
    Ok(list)
}

fn fingerprint(root: &Path, list: &[PathBuf]) -> Result<String> {
    let mut digest = Sha256::new();
    for path in list {
        digest.update(path.to_str().ok_or("non-UTF8 source path")?.as_bytes());
        digest.update(fs::read(root.join(path))?);
    }
    Ok(hex(&digest.finalize()))
}

struct Lease {
    file: fs::File,
}
impl Lease {
    fn acquire(path: PathBuf) -> Result<Self> {
        // The lock belongs to the open file and is released even after a crash.
        // Keep the inode in place so concurrent processes lock the same file.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.try_lock()
            .map_err(|e| std::io::Error::other(format!("cannot lock {}: {e}", path.display())))?;
        Ok(Self { file })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Release immediately even if a concurrent process inherited the
        // open file description before exec. Closing is the fallback.
        let _ = self.file.unlock();
    }
}

// Rustdoc resolves inner module links in the parent scope. These specific
// qualifications leave the mutation inputs unchanged outside the module docs.
fn equivalent_safety_module_links(previous: &[u8], current: &[u8]) -> bool {
    let Ok(previous) = std::str::from_utf8(previous) else {
        return false;
    };
    let header_len = previous
        .split_inclusive('\n')
        .take_while(|line| line.starts_with("//!"))
        .map(str::len)
        .sum::<usize>();
    let (header, rest) = previous.split_at(header_len);
    let mut qualified = header.to_owned();
    for name in [
        "ExecutionPermit",
        "ExecutingTransaction",
        "DescriptorObservation",
        "Postcondition",
        "KernelState::RecoveryRequired",
    ] {
        let link = format!("[`{name}`]");
        if qualified.matches(&link).count() != 1 {
            return false;
        }
        qualified = qualified.replace(&link, &format!("{link}(crate::safety::{name})"));
    }
    current == [qualified.as_bytes(), rest.as_bytes()].concat()
}

fn reuse_mutants(state: &Path, args: &[String]) -> Result<()> {
    let snapshot = state.join("workspace");
    let stamp = json(state.join("source.json"))?;
    if stamp["sha256"].as_str() != Some(&fingerprint(&snapshot, &source_files(&snapshot)?)?) {
        return fail("recorded mutation workspace has changed");
    }
    let mut inputs = vec![
        "Cargo.toml".into(),
        "Cargo.lock".into(),
        "rust-toolchain.toml".into(),
        ".cargo/config.toml".into(),
    ];
    let mut domain = Vec::new();
    files(&root(), Path::new("crates/domain"), &mut domain)?;
    let mut previous = Vec::new();
    files(&snapshot, Path::new("crates/domain"), &mut previous)?;
    domain.sort();
    previous.sort();
    if domain != previous {
        return fail("domain source inventory differs from mutation run");
    }
    inputs.extend(domain);
    let mut qualified_module_links = false;
    for path in &inputs {
        let current = fs::read(root().join(path))?;
        let previous = fs::read(snapshot.join(path))?;
        if current == previous {
            continue;
        }
        if path == Path::new("crates/domain/src/safety.rs")
            && equivalent_safety_module_links(&previous, &current)
        {
            qualified_module_links = true;
        } else {
            return fail(format!("mutation input changed: {}", path.display()));
        }
    }
    let outcome_path = state.join("results/mutants.out/outcomes.json");
    let outcomes = json(&outcome_path)?;
    let scenarios = outcomes["outcomes"]
        .as_array()
        .ok_or("missing mutation outcomes")?;
    let total = outcomes["total_mutants"]
        .as_u64()
        .ok_or("missing mutant count")?;
    if total == 0
        || scenarios.len() as u64 != total + 1
        || outcomes["caught"].as_u64().unwrap_or(0) + outcomes["unviable"].as_u64().unwrap_or(0)
            != total
        || outcomes["missed"] != 0
        || outcomes["timeout"] != 0
        || scenarios[0]["scenario"] != "Baseline"
        || scenarios[0]["summary"] != "Success"
        || scenarios[1..].iter().any(|s| {
            !matches!(s["summary"].as_str(), Some("CaughtMutant" | "Unviable"))
                || !matches!(
                    s["scenario"]["Mutant"]["file"].as_str(),
                    Some("crates/domain/src/safety.rs" | "crates/domain/src/certificate.rs")
                )
        })
    {
        return fail("mutation run is incomplete or contains unexpected outcomes");
    }
    let public_scenarios: Vec<_> = scenarios
        .iter()
        .map(|s| {
            let mutant = &s["scenario"]["Mutant"];
            json!({"summary":s["summary"], "file":mutant["file"], "span":mutant["span"]})
        })
        .collect();
    let public = serde_json::to_string_pretty(&json!({
        "schema":1, "scope":"veliqo-domain safety and certificate",
        "raw_outcomes_sha256":executable_hash(&outcome_path)?,
        "total_mutants":total, "caught":outcomes["caught"], "unviable":outcomes["unviable"],
        "missed":outcomes["missed"], "timeout":outcomes["timeout"], "scenarios":public_scenarios
    }))? + "\n";
    if let Some(path) = option(args, "--output") {
        write(path, &public)?;
    }
    println!(
        "{}",
        json!({"status":"verified", "scope":"veliqo-domain safety and certificate", "inputs_sha256":fingerprint(&root(), &inputs)?,
        "qualified_module_links_only":qualified_module_links,
        "workspace_sha256":stamp["sha256"], "outcomes_sha256":sha256(public.as_bytes()),
        "raw_outcomes_sha256":executable_hash(&outcome_path)?,
        "caught":outcomes["caught"], "unviable":outcomes["unviable"], "missed":outcomes["missed"], "timeout":outcomes["timeout"]})
    );
    Ok(())
}

pub fn mutants(args: &[String]) -> Result<()> {
    if has(args, "--reuse") {
        return reuse_mutants(
            Path::new(option(args, "--state").ok_or("reuse requires --state")?),
            args,
        );
    }
    let state = PathBuf::from(option(args, "--state").unwrap_or("target/safety-mutants"));
    fs::create_dir_all(&state)?;
    let _lease = Lease::acquire(state.join(".veliqo-run.lock"))?;
    let list = source_files(&root())?;
    let digest = fingerprint(&root(), &list)?;
    let stamp = state.join("source.json");
    let snapshot = state.join("workspace");
    if (has(args, "--check") || has(args, "--resume-snapshot")) && !stamp.is_file() {
        return fail("no recorded snapshot to check or resume");
    }
    if stamp.exists() {
        if json(&stamp)?["sha256"].as_str() != Some(&digest) && !has(args, "--resume-snapshot") {
            return fail("source changed; use a new mutation state directory");
        }
        let recorded = json(&stamp)?;
        let snapshot_files = source_files(&snapshot)?;
        if recorded["sha256"].as_str() != Some(&fingerprint(&snapshot, &snapshot_files)?) {
            return fail("mutation snapshot differs from its source stamp");
        }
    } else {
        fs::create_dir(&snapshot)?;
        for path in &list {
            let dest = snapshot.join(path);
            fs::create_dir_all(dest.parent().ok_or("invalid source path")?)?;
            fs::copy(root().join(path), &dest)?;
            // Mutation workers must be able to edit their isolated copy of a sealed source.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut permissions = fs::metadata(&dest)?.permissions();
                permissions.set_mode(permissions.mode() | 0o200);
                fs::set_permissions(&dest, permissions)?;
            }
        }
        if fingerprint(&snapshot, &list)? != digest {
            return fail("mutation snapshot changed during creation");
        }
        write(
            &stamp,
            serde_json::to_string_pretty(&json!({"sha256":digest}))? + "\n",
        )?;
    }
    if has(args, "--check") {
        return Ok(());
    }
    let status = Command::new("cargo")
        .current_dir(&snapshot)
        .args([
            "mutants",
            "--package",
            "veliqo-domain",
            "--features",
            "experimental-safety-kernel",
            "--file",
            "crates/domain/src/safety.rs",
            "--file",
            "crates/domain/src/certificate.rs",
            "--exclude-re",
            "proofs::",
            "--timeout",
            "120",
            "--no-shuffle",
            "--jobs",
            "4",
            "--output",
        ])
        .arg(state.join("results").canonicalize().unwrap_or_else(|_| {
            if state.is_absolute() {
                state.join("results")
            } else {
                root().join(&state).join("results")
            }
        }))
        .arg("--iterate")
        .status()?;
    forward_status(status)
}

fn executable_hash(path: &Path) -> Result<String> {
    Ok(sha256(&fs::read(path)?))
}

fn save_checkpoint(path: &Path, checkpoint: &Value) -> Result<()> {
    write(path, serde_json::to_string_pretty(checkpoint)? + "\n")
}

pub fn fuzz(args: &[String]) -> Result<()> {
    let binary = Path::new(option(args, "--binary").ok_or("safety-fuzz requires --binary")?)
        .canonicalize()?;
    let state = PathBuf::from(option(args, "--state").unwrap_or("target/safety-fuzz"));
    let batches = number(args, "--batches", 100)?;
    let runs = number(args, "--runs", 1_000_000)?;
    let first = number(args, "--first-seed", 1)?;
    if first.checked_add(batches - 1).is_none() {
        return fail("seed range overflow");
    }
    fs::create_dir_all(&state)?;
    let _lease = Lease::acquire(state.join(".veliqo-run.lock"))?;
    let corpus = state.join("corpus");
    let artifacts = state.join("artifacts");
    fs::create_dir_all(&corpus)?;
    fs::create_dir_all(&artifacts)?;
    let mut config = json!({"binary_sha256":executable_hash(&binary)?,"batches":batches,
        "runs":runs,"max_len":4096});
    if first != 1 {
        config["first_seed"] = json!(first);
    }
    let manifest = state.join("checkpoint.json");
    let mut checkpoint = if manifest.exists() {
        json(&manifest)?
    } else {
        json!({"config":config,"completed":[]})
    };
    if checkpoint["config"] != config {
        return fail("configuration changed; use a new state directory");
    }
    let completed = checkpoint["completed"]
        .as_array()
        .ok_or("invalid checkpoint")?;
    if completed.len() > batches as usize {
        return fail("invalid checkpoint length");
    }
    for (i, item) in completed.iter().enumerate() {
        if item["batch"] != i
            || item["seed"] != first + i as u32
            || item["executions"].as_u64().unwrap_or(0) < u64::from(runs)
        {
            return fail("invalid checkpoint entry");
        }
    }
    let start_batch = completed.len() as u32;
    save_checkpoint(&manifest, &checkpoint)?;
    let stats = Regex::new(r"stat::number_of_executed_units:\s*(\d+)")?;
    for batch in start_batch..batches {
        let seed = first + batch;
        let log = state.join(format!("batch-{batch:04}.log"));
        let output = fs::File::create(&log)?;
        let start = Instant::now();
        let status = Command::new(&binary)
            .arg(&corpus)
            .args([
                format!("-runs={runs}"),
                format!("-seed={seed}"),
                "-max_len=4096".into(),
                "-print_final_stats=1".into(),
                format!("-artifact_prefix={}/", artifacts.display()),
            ])
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::from(output))
            .status()?;
        let log_text = fs::read_to_string(&log)?;
        let executions = stats
            .captures(&log_text)
            .and_then(|c| c[1].parse::<u64>().ok())
            .unwrap_or(0);
        if !status.success() || executions < u64::from(runs) {
            return fail(format!(
                "batch {batch} failed or incomplete; inspect {}",
                log.display()
            ));
        }
        checkpoint["completed"].as_array_mut().ok_or("invalid checkpoint")?.push(json!({
            "batch":batch,"seed":seed,"executions":executions,"seconds":start.elapsed().as_secs_f64()
        }));
        save_checkpoint(&manifest, &checkpoint)?;
        println!("Completed {}/{batches}", batch + 1);
    }
    Ok(())
}

fn copy_corpus(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_corpus(&entry.path(), &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            return fail("nonregular corpus entry");
        }
    }
    Ok(())
}

pub fn shards(args: &[String]) -> Result<()> {
    let binary = Path::new(option(args, "--binary").ok_or("safety-fuzz-shards requires --binary")?)
        .canonicalize()?;
    let root_dir = PathBuf::from(option(args, "--root").unwrap_or("target/safety-fuzz"));
    let root_dir = root_dir.canonicalize()?;
    let mut jobs = Vec::new();
    for shard in 0..8 {
        let state = root_dir.join(format!("shard-{shard}"));
        fs::create_dir_all(&state)?;
        if !state.join("corpus").exists() {
            copy_corpus(&root_dir.join("corpus"), &state.join("corpus"))?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("worker.log"))?;
        let child = Command::new(std::env::current_exe()?)
            .args(["verify", "safety-fuzz", "--binary"])
            .arg(&binary)
            .arg("--state")
            .arg(&state)
            .args([
                "--batches",
                "12",
                "--first-seed",
                &(5 + 12 * shard).to_string(),
            ])
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()?;
        jobs.push(child);
    }
    let mut failed = false;
    for mut job in jobs {
        failed |= !job.wait()?.success();
    }
    if failed {
        return fail("a shard failed; inspect worker.log and resume");
    }
    Ok(())
}

pub fn verus(args: &[String]) -> Result<()> {
    let executable = Path::new(option(args, "--verus").ok_or("safety-verus requires --verus")?)
        .canonicalize()?;
    fn extract(
        path: &str,
        marker: &str,
        name: &str,
        contract: &str,
        result: &str,
    ) -> Result<String> {
        let source = fs::read_to_string(path)?;
        let start = format!("// BEGIN VERUS {marker} PREDICATE\n");
        let end = format!("// END VERUS {marker} PREDICATE");
        if source.matches(&start).count() != 1 || source.matches(&end).count() != 1 {
            return fail("production predicate markers missing or ambiguous");
        }
        let predicate = source
            .split(&start)
            .nth(1)
            .and_then(|s| s.split(&end).next())
            .ok_or("missing predicate")?;
        let signature = format!(") -> {result} {{");
        if predicate.matches(&signature).count() != 1 {
            return fail("unexpected production predicate signature");
        }
        Ok(predicate
            .replacen(&format!("const fn {name}"), &format!("fn {name}"), 1)
            .replacen(
                &signature,
                &format!(") -> (result: {result})\n    ensures result == {contract}\n{{"),
                1,
            ))
    }
    let evidence = extract(
        "crates/domain/src/certificate.rs",
        "EVIDENCE",
        "valid_evidence",
        "evidence_allowed(hash_matches, content_known, generation, metadata_known, filesystem_known, minimum_reclaim)",
        "bool",
    )?;
    let transaction = extract(
        "crates/domain/src/safety.rs",
        "TRANSACTION",
        "transaction_matches",
        "transaction_allowed(identity, generation_matches, generation, length, modified, change, content, binding)",
        "bool",
    )?;
    let recovery = extract(
        "crates/domain/src/safety.rs",
        "RECOVERY",
        "decide_recovery",
        "recovery_model(original, bound, content_matches, content_known, length_matches)",
        "RecoveryDecision",
    )?;
    let model = fs::read_to_string("verification/verus/evidence_model.rs")?;
    if [
        "// PRODUCTION_PREDICATE",
        "// PRODUCTION_TRANSACTION",
        "// PRODUCTION_RECOVERY",
    ]
    .iter()
    .any(|marker| model.matches(marker).count() != 1)
    {
        return fail("missing proof insertion point");
    }
    let generated = model
        .replace("// PRODUCTION_PREDICATE", &evidence)
        .replace("// PRODUCTION_TRANSACTION", &transaction)
        .replace("// PRODUCTION_RECOVERY", &recovery);
    let dir = root().join("target/verus-safety");
    fs::create_dir_all(&dir)?;
    let proof = dir.join("evidence_refinement.rs");
    write(&proof, &generated)?;
    let result = Command::new(executable).arg(proof).output()?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    write(dir.join("verus.log"), &log)?;
    write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&json!({
            "exit_code":result.status.code(),"generated_sha256":sha256(generated.as_bytes())
        }))? + "\n",
    )?;
    print!("{log}");
    forward_status(result.status)
}

fn selected_source(path: &str) -> bool {
    let source = ["crates/", "xtask/", "fuzz/", "verification/verus/"]
        .iter()
        .any(|prefix| path.starts_with(prefix));
    let extension = ["rs", "toml", "sql", "lock", "json"]
        .iter()
        .any(|extension| path.ends_with(&format!(".{extension}")));
    (source && extension)
        || matches!(
            path,
            "Cargo.toml"
                | "Cargo.lock"
                | "rust-toolchain.toml"
                | ".cargo/config.toml"
                | ".github/workflows/release.yml"
                | "verification/core-sdk.toml"
                | "scripts/verify_linux_filesystems.sh"
        )
}

pub fn source_digest(args: &[String]) -> Result<()> {
    // Hash the current source, including untracked files and deleted tracked files.
    let listing = output("git", &["ls-files", "-co", "--exclude-standard", "-z"])?;
    let manifest = has(args, "--manifest");
    let mut names: Vec<String> = String::from_utf8(listing.stdout)?
        .split('\0')
        .filter(|path| !path.is_empty() && selected_source(path))
        .map(str::to_owned)
        .collect();
    names.sort();
    let mut digest = Sha256::new();
    let mut entries = Vec::new();
    for name in &names {
        let data = fs::read(name).ok();
        digest.update(name.as_bytes());
        digest.update(b"\0");
        digest
            .update(format!("{}\0", data.as_ref().map_or(-1, |data| data.len() as i64)).as_bytes());
        if let Some(data) = &data {
            digest.update(data);
        }
        if manifest {
            entries.push(json!({
                "path": name,
                "bytes": data.as_ref().map(Vec::len),
                "sha256": data.as_ref().map(|data| sha256(data)),
            }));
        }
    }
    let mut result = json!({
        "revision": text("git", &["rev-parse", "HEAD"])?.trim(),
        "sha256": hex(&digest.finalize()),
        "files": names.len(),
    });
    if manifest {
        result["entries"] = Value::Array(entries);
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{}", serde_json::to_string(&result)?);
    }
    Ok(())
}

#[cfg(test)]
#[path = "safety_tools_tests.rs"]
mod lease_tests;
