use crate::{Result, publication, util::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn hex_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn report_valid(report: &Value) -> bool {
    let url = report["report_url"].as_str().unwrap_or("");
    let host = url
        .strip_prefix("https://")
        .and_then(|s| s.split('/').next())
        .unwrap_or("");
    report["reviewer"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
        && report["independent"] == true
        && !host.is_empty()
        && !host.contains('@')
        && !host.contains(char::is_whitespace)
        && report["report_sha256"].as_str().is_some_and(hex_digest)
}

/// A release tag is either the exact stable tag `v<version>` or a
/// prerelease of it, `v<version>-<suffix>`. The stable tier runs the
/// full attestation gate in `readiness`; prerelease tags are the
/// early-development/public-alpha tier and make no stability claim.
fn valid_release_tag(tag: &str, version: &str) -> bool {
    let exact = format!("v{version}");
    if tag == exact {
        return true;
    }
    let Some(suffix) = tag.strip_prefix(&format!("{exact}-")) else {
        return false;
    };
    !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn check_tag(tag: &str) -> Result<()> {
    let manifest: toml::Value = toml::from_str(&std::fs::read_to_string("Cargo.toml")?)?;
    let version = manifest["workspace"]["package"]["version"]
        .as_str()
        .ok_or("missing workspace version")?;
    if !valid_release_tag(tag, version) {
        return fail("release tag must match the workspace version");
    }
    Ok(())
}

fn readiness(args: &[String]) -> Result<()> {
    let tag = option(args, "--tag").ok_or("release check requires --tag")?;
    check_tag(tag)?;
    if has(args, "--check-tag-only") || tag.contains('-') {
        return Ok(());
    }
    if !text(
        "git",
        &["status", "--porcelain", "--untracked-files=normal"],
    )?
    .trim()
    .is_empty()
    {
        return fail("stable release requires a clean candidate checkout");
    }
    let revision = git_revision()?;
    let digest = publication::source_digest()?;
    let evidence: Value = serde_json::from_str(
        &std::env::var("VELIQO_STABLE_REVIEW")
            .map_err(|_| "protected VELIQO_STABLE_REVIEW is required")?,
    )?;
    let repro = json(option(args, "--repro").unwrap_or("target/trust-evidence/repro.json"))?;
    if evidence["schema"] != 1
        || evidence["revision"] != revision
        || evidence["source_sha256"] != digest
    {
        return fail("review evidence does not match the candidate revision and source");
    }
    let security = &evidence["security_review"];
    let reproduction = &evidence["reproduction"];
    if !report_valid(security)
        || !report_valid(reproduction)
        || security["reviewer"].as_str().map(str::trim)
            == reproduction["reviewer"].as_str().map(str::trim)
    {
        return fail("distinct independent reviewers with report URLs and hashes are required");
    }
    if security["conclusion"] != "approved" || security["open_critical"] != 0 {
        return fail("security review must approve with zero critical findings");
    }
    let expected = reproduction["expected_sha256"].as_str().unwrap_or("");
    if reproduction["conclusion"] != "matched"
        || !hex_digest(expected)
        || reproduction["observed_sha256"] != expected
        || repro["source_sha256"] != digest
        || repro["revision"] != revision
        || repro["source_unchanged"] != true
        || repro["matched"] != true
        || repro["sha256"] != json!([expected, expected])
    {
        return fail("independent reproduction does not match the clean build evidence");
    }
    println!("Stable release attestations match {revision}");
    Ok(())
}

pub(crate) fn utc() -> String {
    // Gregorian conversion from Unix days, independent of the host timezone.
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let z = seconds / 86400 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!(
        "{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn install_test() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let fixture = temp.path().join("previous-source");
    let install = temp.path().join("install");
    let version = "0.0.1";
    let local = regex::Regex::new(
        r#"(?m)^(name = \"(?:veliqo(?:-[a-z]+)?|xtask)\"\nversion = \")0\.0\.1(\")"#,
    )?;
    for name in publication::names()?.into_iter().filter(|n| {
        n == "Cargo.toml"
            || n == "Cargo.lock"
            || n == "rust-toolchain.toml"
            || n == ".cargo/config.toml"
            || n.starts_with("crates/")
            || n.starts_with("xtask/")
    }) {
        let (bytes, _) = publication::read_at(&root(), &name)?;
        let bytes = match name.as_str() {
            "Cargo.toml" => {
                let source = String::from_utf8(bytes)?;
                if !source.contains("version = \"0.0.1\"") {
                    return fail("unexpected workspace version for upgrade fixture");
                }
                source
                    .replace("version = \"0.0.1\"", "version = \"0.0.0\"")
                    .into_bytes()
            }
            "Cargo.lock" => {
                let source = String::from_utf8(bytes)?;
                if local.find_iter(&source).count() != 10 {
                    return fail("unexpected local package versions in upgrade fixture");
                }
                local
                    .replace_all(&source, "${1}0.0.0${2}")
                    .into_owned()
                    .into_bytes()
            }
            _ => bytes,
        };
        let path = fixture.join(name);
        std::fs::create_dir_all(path.parent().ok_or("invalid fixture path")?)?;
        std::fs::write(path, bytes)?;
    }
    let executable = install.join("bin").join(if cfg!(windows) {
        "veliqo.exe"
    } else {
        "veliqo"
    });
    let check_version = |expected: &str| -> Result<()> {
        let output = Command::new(&executable).arg("--version").output()?;
        if !output.status.success()
            || !String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .any(|s| s == expected)
        {
            return fail(format!(
                "installed binary does not report version {expected}"
            ));
        }
        Ok(())
    };
    let install_from = |path: &Path, force: bool| -> Result<()> {
        let mut command = Command::new("cargo");
        command
            .args(["install", "--locked", "--path"])
            .arg(path)
            .arg("--root")
            .arg(&install);
        if force {
            command.arg("--force");
        }
        if !command.status()?.success() {
            return fail("cargo install failed");
        }
        Ok(())
    };
    install_from(&fixture.join("crates/cli"), false)?;
    check_version("0.0.0")?;
    install_from(&root().join("crates/cli"), true)?;
    check_version(version)?;
    if !Command::new("cargo")
        .args(["uninstall", "veliqo-cli", "--root"])
        .arg(&install)
        .status()?
        .success()
    {
        return fail("cargo uninstall failed");
    }
    if executable.exists() {
        return fail("uninstalled executable remains");
    }
    Ok(())
}

fn package_verify() -> Result<()> {
    let metadata = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1", "--locked"])
        .current_dir(root())
        .output()?;
    if !metadata.status.success() {
        return fail(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&metadata.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&metadata.stdout)?;
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or("missing workspace members")?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or("missing workspace packages")?;
    let mut config = String::from("[patch.crates-io]\n");
    let mut count = 0;
    for package in packages.iter().filter(|p| members.contains(&p["id"])) {
        let name = package["name"].as_str().ok_or("missing package name")?;
        let has_library = package["targets"].as_array().is_some_and(|targets| {
            targets.iter().any(|target| {
                target["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.contains(&json!("lib")))
            })
        });
        if !has_library {
            continue;
        }
        let manifest = Path::new(
            package["manifest_path"]
                .as_str()
                .ok_or("missing package manifest")?,
        );
        let directory = manifest
            .parent()
            .and_then(Path::to_str)
            .ok_or("invalid package directory")?;
        config.push_str(&format!(
            "{} = {{ path = {} }}\n",
            serde_json::to_string(name)?,
            serde_json::to_string(directory)?
        ));
        count += 1;
    }
    if count == 0 {
        return fail("no workspace libraries to verify");
    }
    // Verify each archive with the candidate libraries, even before those versions are published.
    let temporary = tempfile::tempdir()?;
    let path = temporary.path().join("candidate-patches.toml");
    std::fs::write(&path, config)?;
    let status = Command::new("cargo")
        .args([
            "package",
            "--workspace",
            "--allow-dirty",
            "--locked",
            "--config",
        ])
        .arg(path)
        .current_dir(root())
        .status()?;
    if !status.success() {
        return fail("candidate package verification failed");
    }
    Ok(())
}

/// Portable SDK workflow compiled and executed by an external consumer.
///
/// It intentionally uses only the public facade and the same dry-run
/// duplicate-detection path as `tests/portable_run.rs`, so a packaged SDK is
/// proven usable from a project that has no path dependency on this workspace.
const CONSUMER_SOURCE: &str = r#"use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn main() {
    let mut dir = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    dir.push(format!(
        "veliqo-external-consumer-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create consumer fixture directory");

    let payload = vec![42u8; 32 * 1024];
    fs::write(dir.join("a.bin"), &payload).expect("write first fixture");
    fs::write(dir.join("b.bin"), &payload).expect("write second fixture");

    let config = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        dedupe: true,
        compress: false,
        min_size: 1,
        ..Default::default()
    };
    let report = Optimizer::new()
        .optimize(&config, &CancellationToken::new())
        .expect("external consumer optimize");
    assert!(report.report().dry_run, "dry run must not mutate files");
    assert_eq!(report.report().plan.duplicate_files, 2);
    assert_eq!(fs::read(dir.join("a.bin")).expect("read first fixture"), payload);
    assert_eq!(fs::read(dir.join("b.bin")).expect("read second fixture"), payload);

    let _ = fs::remove_dir_all(&dir);
    println!(
        "VELIQO_CONSUMER_OK duplicate_files={}",
        report.report().plan.duplicate_files
    );
}
"#;

/// Build the external consumer manifest: depend on the SDK by its published
/// version while redirecting every internal Veliqo dependency to the exact
/// extracted package archives under test.
fn consumer_manifest(version: &str, patches: &[(String, PathBuf)]) -> Result<String> {
    let mut manifest = format!(
        "[package]\nname = \"veliqo-external-consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nveliqo = \"{version}\"\n\n[patch.crates-io]\n"
    );
    for (name, path) in patches {
        manifest.push_str(&format!(
            "{} = {{ path = {} }}\n",
            serde_json::to_string(name)?,
            serde_json::to_string(path)?
        ));
    }
    Ok(manifest)
}

/// Verify the published package set from outside the workspace.
///
/// Every publishable crate is packaged, the `.crate` archives are extracted,
/// and a throwaway project consumes the `veliqo` SDK through those archives
/// only. This catches missing packaged files, broken rewritten manifests and
/// feature/API regressions that in-workspace path tests cannot.
fn consumer_check() -> Result<()> {
    // `package-verify` performs the full per-archive build; here we only need
    // the archives themselves and package quickly without a second verify.
    let status = Command::new("cargo")
        .args([
            "package",
            "--workspace",
            "--no-verify",
            "--allow-dirty",
            "--locked",
        ])
        .current_dir(root())
        .status()?;
    if !status.success() {
        return fail("packaging crates for the external consumer failed");
    }

    // The nine publishable crates are workspace members with `publish` unset;
    // private members such as `xtask` carry an empty publish list.
    let metadata = metadata()?;
    let members: std::collections::BTreeSet<&str> = metadata["workspace_members"]
        .as_array()
        .ok_or("missing workspace members")?
        .iter()
        .filter_map(|id| id.as_str())
        .collect();
    let expected: std::collections::BTreeSet<String> = metadata["packages"]
        .as_array()
        .ok_or("missing packages")?
        .iter()
        .filter(|package| {
            package["id"]
                .as_str()
                .is_some_and(|id| members.contains(id))
        })
        .filter(|package| {
            // Null/absent => publish to the default registry; an empty list is
            // how `publish = false` appears in cargo metadata.
            match package.get("publish") {
                None | Some(Value::Null) => true,
                Some(Value::Array(registries)) => !registries.is_empty(),
                Some(_) => true,
            }
        })
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect();
    if expected.is_empty() {
        return fail("no publishable workspace crates found");
    }

    let package_dir = root().join("target").join("package");
    let work = tempfile::tempdir()?;
    let extracted_root = work.path().join("archives");
    std::fs::create_dir_all(&extracted_root)?;

    for entry in std::fs::read_dir(&package_dir)? {
        let path = entry?.path();
        let is_veliqo_crate = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("veliqo-") && name.ends_with(".crate"));
        if !is_veliqo_crate {
            continue;
        }
        let file = std::fs::File::open(&path)?;
        let decoder = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        for member in archive.entries()? {
            let mut member = member?;
            if !member.unpack_in(&extracted_root)? {
                return fail(format!("unsafe path in package archive {}", path.display()));
            }
        }
    }

    let mut patches: Vec<(String, PathBuf)> = Vec::new();
    let mut packaged: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut sdk_version = None;
    for entry in std::fs::read_dir(&extracted_root)? {
        let directory = entry?.path();
        if !directory.is_dir() {
            continue;
        }
        let manifest_path = directory.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest: toml::Value = toml::from_str(&std::fs::read_to_string(&manifest_path)?)?;
        let Some(package) = manifest.get("package") else {
            continue;
        };
        let Some(name) = package.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !name.starts_with("veliqo") {
            continue;
        }
        let version = package
            .get("version")
            .and_then(|v| v.as_str())
            .ok_or("packaged crate is missing its version")?
            .to_owned();
        if name == "veliqo" {
            sdk_version = Some(version);
        }
        packaged.insert(name.to_owned());
        patches.push((name.to_owned(), directory));
    }

    if packaged != expected {
        let missing: Vec<_> = expected.difference(&packaged).collect();
        let extra: Vec<_> = packaged.difference(&expected).collect();
        return fail(format!(
            "packaged crate set does not match publishable workspace set; missing={missing:?} extra={extra:?}"
        ));
    }
    let version = sdk_version.ok_or("veliqo SDK archive was not packaged")?;

    let consumer = work.path().join("consumer");
    std::fs::create_dir_all(consumer.join("src"))?;
    std::fs::write(
        consumer.join("Cargo.toml"),
        consumer_manifest(&version, &patches)?,
    )?;
    std::fs::write(consumer.join("src").join("main.rs"), CONSUMER_SOURCE)?;

    // Keep consumer build artifacts in a dedicated, cacheable target directory
    // so the isolated external build never shares fingerprints with the
    // workspace target, while CI can still cache it between runs.
    let consumer_target = root().join("target").join("package-consumer");
    std::fs::create_dir_all(&consumer_target)?;
    let cache_dir = work.path().join("cache");
    let output = Command::new("cargo")
        .args(["run", "--quiet"])
        .current_dir(&consumer)
        .env("CARGO_TARGET_DIR", &consumer_target)
        .env("VELIQO_CACHE_DIR", &cache_dir)
        .output()?;
    if !output.status.success() {
        return fail(format!(
            "external SDK consumer failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.contains("VELIQO_CONSUMER_OK") {
        return fail(format!(
            "external SDK consumer finished without the success marker:\n{stdout}"
        ));
    }
    println!(
        "External SDK consumer verified against {} packaged crates (veliqo {version})",
        patches.len()
    );
    Ok(())
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex(&hash.finalize()))
}

#[cfg(target_os = "macos")]
fn apfs_temp() -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = std::env::temp_dir();
    let name = CString::new(path.as_os_str().as_bytes())?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(name.as_ptr(), &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let fs = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    if fs.to_bytes() != b"apfs" {
        return fail("native APFS evidence requires an APFS temporary directory");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn apfs_temp() -> Result<()> {
    fail("native APFS evidence requires macOS")
}

fn capture(args: &[String]) -> Result<()> {
    let name = option(args, "--name").ok_or("capture requires --name")?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
    {
        return fail("invalid evidence name");
    }
    let scope = option(args, "--scope").ok_or("capture requires --scope")?;
    let boundary = args
        .iter()
        .position(|a| a == "--")
        .ok_or("capture requires -- COMMAND")?;
    // Options after `--` belong to the captured command. In particular, many
    // verification commands accept their own `--output` path.
    let directory =
        PathBuf::from(option(&args[..boundary], "--output").unwrap_or("target/trust-evidence"));
    let command = &args[boundary + 1..];
    if command.is_empty() {
        return fail("capture requires a command");
    }
    let native_apfs = has(args, "--require-apfs");
    if native_apfs {
        apfs_temp()?;
    }
    std::fs::create_dir_all(&directory)?;
    let revision = git_revision()?;
    let binding = publication::manifest_binding()?;
    let source = match &binding {
        Some((digest, _)) => digest.clone(),
        None => publication::source_digest()?,
    };
    let started = utc();
    let clock = Instant::now();
    let log = directory.join(format!("{name}.log"));
    let stream = std::fs::File::create(&log)?;
    let status = Command::new(&command[0])
        .args(&command[1..])
        .stdout(Stdio::from(stream.try_clone()?))
        .stderr(Stdio::from(stream))
        .status();
    let code = status.ok().and_then(|s| s.code()).unwrap_or(127);
    let unchanged = match publication::manifest_binding()? {
        Some((digest, _)) => digest == source,
        None => publication::source_digest()? == source,
    } && git_revision()? == revision;
    let mut artifacts = serde_json::Map::new();
    let mut errors = Vec::new();
    for pair in args[..boundary].windows(2).filter(|p| p[0] == "--artifact") {
        let path = Path::new(&pair[1]);
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("invalid artifact name")?;
        if !path.is_file() || artifacts.contains_key(name) {
            errors.push(name.to_owned());
        } else {
            artifacts.insert(name.into(), json!(hash_file(path)?));
        }
    }
    for required in crate::trust::required(name) {
        if !artifacts.contains_key(*required) {
            errors.push(format!("missing required artifact: {required}"));
        }
    }
    let passed = code == 0 && unchanged && errors.is_empty();
    let run_url = match (
        std::env::var("GITHUB_SERVER_URL"),
        std::env::var("GITHUB_REPOSITORY"),
        std::env::var("GITHUB_RUN_ID"),
    ) {
        (Ok(s), Ok(r), Ok(i)) => Some(format!("{s}/{r}/actions/runs/{i}")),
        _ => None,
    };
    let document = json!({
        "schema": 1, "name": name, "scope": scope, "command": command, "started_utc": started,
        "finished_utc": utc(), "duration_seconds": clock.elapsed().as_secs_f64(), "exit_code": code,
        "status": if passed { "verified" } else { "failed" }, "artifacts": artifacts, "artifact_errors": errors,
        "source_sha256": source,
        "manifest_sha256": binding.as_ref().map(|(_, hash)| hash.clone()),
        "source_unchanged": unchanged, "revision": revision,
        "worktree_dirty": !text("git", &["status", "--porcelain"])?.trim().is_empty(),
        "platform": std::env::consts::OS, "architecture": std::env::consts::ARCH,
        "native_apfs": native_apfs, "rustc": text("rustc", &["--version"])?.trim(),
        "log_sha256": hash_file(&log)?, "run_url": run_url
    });
    write(
        directory.join(format!("{name}.json")),
        serde_json::to_string_pretty(&document)? + "\n",
    )?;
    println!("{name}: {} ({code}); {}", document["status"], log.display());
    if !passed {
        eprintln!(
            "{}",
            String::from_utf8_lossy(&std::fs::read(log)?)
                .chars()
                .rev()
                .take(12000)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        );
        return fail("verification failed or evidence changed");
    }
    Ok(())
}

fn safe_archive_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', ':'])
        && !name.starts_with('/')
        && name.split('/').all(|s| s != "." && s != "..")
}

fn inspect_member(name: &str, data: &[u8]) -> Result<()> {
    if !safe_archive_name(name)
        || !matches!(
            name.trim_end_matches('/').rsplit('/').next(),
            Some("veliqo" | "veliqo.exe" | "README.md" | "CHANGELOG.md" | "LICENSE")
        )
    {
        return fail(format!("unexpected distribution member: {name}"));
    }
    // Binary payloads are scanned as bytes; NUL bytes are expected in executables.
    if !publication::sensitive(data).is_empty() {
        return fail(format!("sensitive content in {name}"));
    }
    Ok(())
}

fn read_member(reader: impl Read, size: u64) -> Result<Vec<u8>> {
    const LIMIT: u64 = 256 * 1024 * 1024;
    if size > LIMIT {
        return fail("archive member exceeds size limit");
    }
    let mut data = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return fail("archive member exceeds size limit");
    }
    Ok(data)
}

fn check_archive(path: &Path) -> Result<()> {
    let file = std::fs::File::open(path)?;
    let name = path.to_string_lossy();
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file)?;
        if zip.len() > 1024 {
            return fail("too many archive members");
        }
        for i in 0..zip.len() {
            let item = zip.by_index(i)?;
            let name = item.name()?.into_owned();
            if !safe_archive_name(&name)
                || item.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000)
            {
                return fail("unsafe zip member");
            }
            if !item.is_dir() {
                let size = item.size();
                inspect_member(&name, &read_member(item, size)?)?;
            }
        }
    } else {
        let reader: Box<dyn Read> = if name.ends_with(".tar.xz") {
            Box::new(lzma_rust2::XzReader::new_mem_limit(file, false, 128 * 1024))
        } else if name.ends_with(".tar.gz") {
            Box::new(flate2::read::GzDecoder::new(file))
        } else {
            return fail("unsupported archive");
        };
        let mut archive = tar::Archive::new(reader);
        for (i, entry) in archive.entries()?.enumerate() {
            if i >= 1024 {
                return fail("too many archive members");
            }
            let entry = entry?;
            let name = entry
                .path()?
                .to_str()
                .ok_or("non-UTF8 archive path")?
                .to_owned();
            if !safe_archive_name(&name) {
                return fail("unsafe tar member");
            }
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                continue;
            }
            if !kind.is_file() {
                return fail("nonregular tar member");
            }
            let size = entry.size();
            inspect_member(&name, &read_member(entry, size)?)?;
        }
    }
    Ok(())
}

fn artifacts(args: &[String]) -> Result<()> {
    let dir = Path::new(args.first().ok_or("artifacts requires a directory")?);
    if !dir.is_dir() || std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
        return fail("unsafe distribution directory");
    }
    let checksums = has(args, "--checksums");
    let installers = has(args, "--installers");
    let mut count = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let archive = [".tar.xz", ".tar.gz", ".zip"]
            .iter()
            .any(|e| name.ends_with(e));
        let installer = name.ends_with(".sh") || name.ends_with(".ps1");
        if !(if checksums {
            archive || installer
        } else if installers {
            installer
        } else {
            archive
        }) {
            continue;
        }
        if !entry.file_type()?.is_file() {
            return fail(format!("unsafe release subject: {name}"));
        }
        count += 1;
        if checksums {
            let sidecar = dir.join(format!("{name}.sha256"));
            if !std::fs::symlink_metadata(&sidecar)?.is_file() {
                return fail("unsafe checksum sidecar");
            }
            let checksum = std::fs::read_to_string(sidecar)?;
            if checksum.split_whitespace().next() != Some(hash_file(&path)?.as_str()) {
                return fail(format!("checksum mismatch: {name}"));
            }
        } else if installers {
            if !publication::sensitive(&std::fs::read(path)?).is_empty() {
                return fail(format!("sensitive installer: {name}"));
            }
        } else {
            check_archive(&path)?;
        }
    }
    if count == 0 {
        return fail("no matching release subjects");
    }
    println!("Checked {count} distribution subjects");
    Ok(())
}

fn public_index() -> Result<std::collections::BTreeMap<String, (String, String)>> {
    let raw = output("git", &["ls-files", "--stage", "-z"])?;
    let mut expected = std::collections::BTreeMap::new();
    for rec in raw.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let (header, name) = std::str::from_utf8(rec)?
            .split_once('\t')
            .ok_or("invalid index")?;
        let fields: Vec<_> = header.split_whitespace().collect();
        if !publication::public(name) {
            continue;
        }
        if fields.len() != 3 || !matches!(fields[0], "100644" | "100755") || fields[2] != "0" {
            return fail(format!("unapproved index entry: {name}"));
        }
        expected.insert(
            name.to_owned(),
            (fields[0].to_owned(), fields[1].to_owned()),
        );
    }
    if expected.is_empty() {
        return fail("empty index");
    }
    Ok(expected)
}

fn source_create(path: &Path) -> Result<()> {
    let entries = public_index()?;
    let parent = path.parent().ok_or("archive requires a parent directory")?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let gzip = flate2::GzBuilder::new()
            .mtime(0)
            .write(tmp.as_file_mut(), flate2::Compression::default());
        let mut archive = tar::Builder::new(gzip);
        for (name, (mode, oid)) in entries {
            let size: u64 = text("git", &["cat-file", "-s", &oid])?.trim().parse()?;
            if size > 64 * 1024 * 1024 {
                return fail(format!("source file too large: {name}"));
            }
            let data = output("git", &["cat-file", "blob", &oid])?.stdout;
            if data.len() as u64 != size || !publication::inspect(&name, &data).is_empty() {
                return fail(format!("source blob requires review: {name}"));
            }
            let mut header = tar::Header::new_gnu();
            header.set_size(size);
            header.set_mode(if mode == "100755" { 0o755 } else { 0o644 });
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_cksum();
            archive.append_data(&mut header, &name, data.as_slice())?;
        }
        archive.into_inner()?.finish()?;
    }
    let digest = hash_file(tmp.path())?;
    tmp.persist(path)?;
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid archive name")?;
    write(
        path.with_extension("gz.sha256"),
        format!("{digest}  {filename}\n"),
    )?;
    source_archive(path)
}

fn source_archive(path: &Path) -> Result<()> {
    use sha1::Sha1;
    let expected = public_index()?;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return fail("unsafe source archive");
    }
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(path)?));
    let mut seen = std::collections::BTreeSet::new();
    let mut prefix = None;
    for entry in archive.entries()? {
        let entry = entry?;
        let name = entry.path()?.to_str().ok_or("non-UTF8 path")?.to_owned();
        if !safe_archive_name(&name) {
            return fail("unsafe source path");
        }
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return fail("nonregular source member");
        }
        let prefix = prefix.get_or_insert_with(|| {
            if expected.contains_key(&name) {
                String::new()
            } else {
                name.split('/').next().unwrap_or("").to_owned() + "/"
            }
        });
        let relative = name
            .strip_prefix(prefix.as_str())
            .ok_or("inconsistent source prefix")?;
        let (mode, oid) = expected.get(relative).ok_or("unexpected source member")?;
        if !seen.insert(relative.to_owned())
            || (entry.header().mode()? & 0o111 != 0) != (mode == "100755")
        {
            return fail("duplicate source member or mode mismatch");
        }
        let size = entry.size();
        let data = read_member(entry, size)?;
        let mut object = format!("blob {}\0", data.len()).into_bytes();
        object.extend_from_slice(&data);
        let hash = if oid.len() == 40 {
            hex(&Sha1::digest(&object))
        } else {
            sha256(&object)
        };
        if &hash != oid {
            return fail("source content differs from index");
        }
    }
    if seen.len() != expected.len() {
        return fail("source archive is incomplete");
    }
    println!("Verified {} source entries", seen.len());
    Ok(())
}

fn build(args: &[String]) -> Result<()> {
    if args.is_empty() {
        return fail("release build requires a command");
    }
    let sysroot = text("rustc", &["--print", "sysroot"])?;
    if sysroot.trim().is_empty() {
        return fail("cannot determine the Rust sysroot");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or("cannot determine home directory")?;
    let cargo = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"));
    let mut mappings = vec![
        (home, "/build-home"),
        (std::env::temp_dir(), "/build-temp"),
        (cargo, "/cargo"),
        (PathBuf::from(sysroot.trim()), "/rust-toolchain"),
        (root(), "/veliqo"),
    ];
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        mappings.push((target.into(), "/veliqo-target"));
    }
    let flags = build_flags(
        std::env::var("CARGO_ENCODED_RUSTFLAGS").ok().as_deref(),
        &std::env::var("RUSTFLAGS").unwrap_or_default(),
        &mappings,
    );
    let status = Command::new(&args[0])
        .args(&args[1..])
        .env_remove("RUSTFLAGS")
        .env("CARGO_ENCODED_RUSTFLAGS", flags)
        .status()?;
    forward_status(status)
}

fn build_flags(encoded: Option<&str>, plain: &str, mappings: &[(PathBuf, &str)]) -> String {
    let mut flags: Vec<String> = match encoded.filter(|s| !s.is_empty()) {
        Some(s) => s.split('\x1f').map(str::to_owned).collect(),
        None => plain.split_whitespace().map(str::to_owned).collect(),
    };
    flags.extend(
        mappings
            .iter()
            .map(|(from, to)| format!("--remap-path-prefix={}={to}", from.display())),
    );
    flags.join("\x1f")
}

fn repro(args: &[String]) -> Result<()> {
    let dest = option(args, "--output").ok_or("repro requires --output")?;
    let before = publication::source_digest()?;
    let revision = git_revision()?;
    // The release epoch is part of the sealed source, so builds also work
    // when the snapshot has no Git directory.
    let epoch = json(root().join("release/evidence.json"))?["source_date_epoch"]
        .as_u64()
        .ok_or("release source_date_epoch must be a nonnegative integer")?
        .to_string();
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let build = tmp.path().join("build");
    let mut hashes = Vec::new();
    for _ in 0..2 {
        std::fs::create_dir(&workspace)?;
        for name in publication::names()?
            .into_iter()
            .filter(|n| publication::public(n))
        {
            let (data, mode) = publication::read_at(&root(), &name)?;
            let dest = workspace.join(name);
            std::fs::create_dir_all(dest.parent().ok_or("missing parent")?)?;
            std::fs::write(&dest, data)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dest, std::fs::Permissions::from_mode(mode & 0o777))?;
            }
            #[cfg(not(unix))]
            let _ = mode;
        }
        let cargo = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .unwrap_or_default(),
                )
                .join(".cargo")
            });
        let cargo = cargo.canonicalize()?;
        let mut flags = format!(
            "--remap-path-prefix={}=/veliqo-temp --remap-path-prefix={}=/veliqo-cargo --remap-path-prefix={}=/veliqo --remap-path-prefix={}=/veliqo-build",
            tmp.path().display(),
            cargo.display(),
            workspace.display(),
            build.display()
        );
        if cfg!(target_os = "macos") {
            flags.push_str(" -C link-arg=-Wl,-reproducible");
        }
        let mut command = Command::new("cargo");
        #[cfg(unix)]
        {
            let cflags = format!(
                "{} -ffile-prefix-map={}=/veliqo-temp -ffile-prefix-map={}=/veliqo-cargo -ffile-prefix-map={}=/veliqo -ffile-prefix-map={}=/veliqo-build",
                std::env::var("CFLAGS").unwrap_or_default(),
                tmp.path().display(),
                cargo.display(),
                workspace.display(),
                build.display()
            );
            command.env("CFLAGS", cflags);
        }
        let status = command
            .current_dir(&workspace)
            .args([
                "build",
                "--release",
                "--locked",
                "-p",
                "veliqo-cli",
                "--bin",
                "veliqo",
            ])
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env("RUSTFLAGS", flags)
            .env("CARGO_TARGET_DIR", &build)
            .env("CARGO_INCREMENTAL", "0")
            .env("SOURCE_DATE_EPOCH", epoch.trim())
            .status()?;
        if !status.success() {
            return fail("clean release build failed");
        }
        let exe = if cfg!(windows) {
            "veliqo.exe"
        } else {
            "veliqo"
        };
        let binary = build.join("release").join(exe);
        hashes.push(hash_file(&binary)?);
        std::fs::copy(
            &binary,
            tmp.path()
                .join(if hashes.len() == 1 { "first" } else { "second" }),
        )?;
        // Both directories were created inside this private temporary directory.
        std::fs::remove_dir_all(&build)?;
        std::fs::remove_dir_all(&workspace)?;
    }
    let unchanged = before == publication::source_digest()? && revision == git_revision()?;
    let matched = hashes[0] == hashes[1];
    if !matched && let Some(dir) = option(args, "--diagnostics-dir") {
        std::fs::create_dir_all(dir)?;
        for name in ["first", "second"] {
            std::fs::copy(tmp.path().join(name), Path::new(dir).join(name))?;
        }
    }
    let result = json!({"schema": 1, "source_sha256": before, "source_unchanged": unchanged,
        "revision": revision, "rustc": text("rustc", &["-vV"])?.trim(), "source_date_epoch": epoch.trim(),
        "sha256": hashes, "matched": matched,
        "scope": "Unsigned CLI, clean builds at fixed paths on the same host, toolchain and dependency cache"});
    let rendered = serde_json::to_string_pretty(&result)? + "\n";
    write(dest, &rendered)?;
    print!("{rendered}");
    if !matched || !unchanged {
        return fail("reproduction failed");
    }
    Ok(())
}

pub fn evidence(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("check") {
        "capture" => capture(&args[1..]),
        "render" => crate::trust::render(&args[1..]),
        "check" => check_evidence(&args[1..]),
        other => fail(format!("unknown evidence command: {other}")),
    }
}

fn evidence_errors(doc: &Value, digest: &str, require_ready: bool) -> Vec<String> {
    if !doc.is_object() {
        return vec!["Release evidence is not a JSON object".into()];
    }
    let mut errors = Vec::new();
    for field in [
        "schema",
        "candidate",
        "toolchain",
        "host",
        "gates",
        "native_platforms",
        "security",
        "benchmarks",
        "artifacts",
        "blockers",
        "known_limitations",
        "decision",
    ] {
        if doc.get(field).is_none() {
            errors.push(format!("Missing field: {field}"));
        }
    }
    if doc["schema"] != 1 {
        errors.push("Unsupported evidence schema".into());
    }
    if !doc["candidate"].is_object() {
        errors.push("Candidate metadata is missing".into());
    } else {
        if doc["candidate"]["source_sha256"].as_str() != Some(digest) {
            errors.push(format!(
                "Stale evidence: candidate source_sha256 does not match the current digest {digest}"
            ));
        }
        if doc["candidate"]["version"]
            .as_str()
            .is_none_or(str::is_empty)
        {
            errors.push("Candidate version is missing".into());
        }
    }
    if !matches!(
        doc["decision"].as_str(),
        Some("READY FOR RELEASE" | "NOT READY FOR RELEASE")
    ) {
        errors.push("Decision must be READY FOR RELEASE or NOT READY FOR RELEASE".into());
    }
    if require_ready && doc["decision"] != "READY FOR RELEASE" {
        errors.push(format!("Release decision is {}", doc["decision"]));
    }
    errors
}

fn check_evidence(args: &[String]) -> Result<()> {
    let path = option(args, "--evidence")
        .or_else(|| {
            args.first()
                .filter(|s| !s.starts_with('-'))
                .map(String::as_str)
        })
        .unwrap_or("RELEASE_EVIDENCE.json");
    let doc = json(path)?;
    let digest = if let Some(snapshot) = option(args, "--snapshot") {
        publication::verify_snapshot(Path::new(snapshot))?;
        json(Path::new(snapshot).join("RELEASE_MANIFEST.json"))?["source_sha256"]
            .as_str()
            .ok_or("snapshot manifest has no source digest")?
            .to_owned()
    } else {
        publication::candidate_digest()?
    };
    let errors = evidence_errors(&doc, &digest, has(args, "--require-ready"));
    if !errors.is_empty() {
        return fail(errors.join("\n"));
    }
    println!(
        "Release evidence matches source {digest} ({})",
        doc["decision"].as_str().unwrap_or("")
    );
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("plan") {
        "check" => readiness(&args[1..]),
        "artifacts" => artifacts(&args[1..]),
        "source-create" => source_create(Path::new(
            args.get(1).ok_or("source-create requires a path")?,
        )),
        "source-archive" => source_archive(Path::new(
            args.get(1).ok_or("source-archive requires a path")?,
        )),
        "build" => build(args[1..].strip_prefix(&["--".into()]).unwrap_or(&args[1..])),
        "dist-repository" => crate::distribution::run(&args[1..]),
        "repro" => repro(&args[1..]),
        "report" => crate::report::generate(&args[1..]),
        "order-check" => crate::order::check(),
        "plan" => crate::util::run("dist", &["plan", "--allow-dirty", "--output-format=json"]),
        "install-test" => install_test(),
        "package-verify" => package_verify(),
        "consumer" => consumer_check(),
        other => fail(format!("unknown release command: {other}")),
    }
}

#[cfg(test)]
#[path = "release_tests.rs"]
mod tests;
