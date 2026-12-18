//! Shared Core/SDK verification checkpoints and exclusive source ownership.

use crate::{Result, util::*};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const REGISTRY: &str = "verification/core-sdk.toml";
static CANCELLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

#[cfg(unix)]
extern "C" fn cancel(_: libc::c_int) {
    CANCELLED.store(true, Ordering::Relaxed);
}

fn install_cancellation() -> Result<()> {
    CANCELLED.store(false, Ordering::Relaxed);
    #[cfg(unix)]
    unsafe {
        for signal in [libc::SIGINT, libc::SIGTERM] {
            if libc::signal(signal, cancel as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return fail("cannot install coordinator cancellation handler");
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Registry {
    schema: u32,
    sources: Vec<String>,
    shared_sources: Vec<String>,
    scopes: BTreeMap<String, Vec<String>>,
    requirements: Vec<Requirement>,
    jobs: Vec<Job>,
}

#[derive(Deserialize)]
struct Requirement {
    id: String,
    acceptance: String,
    jobs: Vec<String>,
    manual: Option<String>,
}

#[derive(Deserialize)]
struct Job {
    id: String,
    #[serde(default)]
    scope: Option<String>,
    command: Vec<String>,
    probe: Option<Vec<String>>,
    cpu: usize,
    memory_mib: usize,
    #[serde(default = "default_disk_mib")]
    disk_mib: usize,
    #[serde(default = "default_io_slots")]
    io_slots: usize,
    #[serde(default = "default_priority")]
    priority: u8,
    timeout_seconds: u64,
    #[serde(default)]
    min_tests: usize,
    #[serde(default)]
    required_tests: Vec<String>,
    #[serde(default)]
    required_output: Vec<String>,
    #[serde(default)]
    min_proofs: usize,
    #[serde(default)]
    min_mutants: usize,
    #[serde(default)]
    exclusive: bool,
    #[serde(default)]
    directories: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Revision {
    head: String,
    source_sha256: String,
    toolchain: String,
    host: String,
}

const fn default_disk_mib() -> usize {
    512
}

const fn default_io_slots() -> usize {
    1
}

const fn default_priority() -> u8 {
    50
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetadataPackage>,
}

#[derive(Deserialize)]
struct MetadataPackage {
    manifest_path: PathBuf,
    dependencies: Vec<MetadataDependency>,
}

#[derive(Deserialize)]
struct MetadataDependency {
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Running,
    Passed,
    Failed,
    Blocked,
    Interrupted,
    Stale,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    job: String,
    command: Vec<String>,
    revision: Revision,
    outcome: Outcome,
    owner_pid: Option<u32>,
    child_pid: Option<u32>,
    cpu: usize,
    memory_mib: usize,
    #[serde(default = "default_disk_mib")]
    disk_mib: usize,
    #[serde(default = "default_io_slots")]
    io_slots: usize,
    #[serde(default)]
    exclusive: bool,
    attempt: u64,
    log: Option<String>,
    detail: String,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    schema: u32,
    records: BTreeMap<String, Record>,
    claims: BTreeMap<String, String>,
    #[serde(default)]
    attestations: BTreeMap<String, Attestation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema: u32,
    requirement: String,
    head: String,
    source_sha256: String,
    result: String,
    evidence: String,
}

#[derive(Serialize, Deserialize)]
struct Attestation {
    reviewer: String,
    artifact_sha256: String,
    artifact: String,
}

fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.is_ascii()
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn owned_scope(path: &str) -> bool {
    valid_relative(path)
        && ([
            "crates/domain",
            "crates/core",
            "crates/policy",
            "crates/engine",
            "crates/persistence",
            "crates/apfs",
            "crates/system",
            "crates/veliqo",
            "crates/cli",
            "fuzz",
            "verification",
            "xtask/src/coordinator.rs",
            "xtask/src/coordinator_snapshot.rs",
            "xtask/src/coordinator_missions.rs",
            "xtask/src/coordinator_integration.rs",
            "xtask/src/main.rs",
            "xtask/src/verification.rs",
            "docs/mission/core-sdk.md",
        ]
        .iter()
        .any(|p| path == *p || path.starts_with(&format!("{p}/")))
            || [
                "Cargo.toml",
                "Cargo.lock",
                "rust-toolchain.toml",
                ".cargo/config.toml",
            ]
            .contains(&path))
}

fn overlaps(a: &str, b: &str) -> bool {
    // APFS commonly uses case insensitive names. Treat case variants as the same claim.
    let a = a.to_ascii_lowercase();
    let b = b.to_ascii_lowercase();
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn registry() -> Result<Registry> {
    let registry: Registry = toml::from_str(&fs::read_to_string(REGISTRY)?)?;
    if registry.schema != 1 || registry.sources.is_empty() {
        return fail("invalid Core/SDK registry schema or sources");
    }
    validate_sources(&registry)?;
    let mut packages = Vec::new();
    for manifest in ["Cargo.toml", "fuzz/Cargo.toml"] {
        let metadata: Metadata = serde_json::from_str(&text(
            "cargo",
            &[
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--locked",
                "--manifest-path",
                manifest,
            ],
        )?)?;
        packages.extend(metadata.packages);
    }
    validate_scope_dependencies(
        &registry,
        &std::env::current_dir()?.canonicalize()?,
        &packages,
    )?;
    let mut ids = BTreeSet::new();
    for job in &registry.jobs {
        if !identifier(&job.id)
            || !ids.insert(job.id.clone())
            || job.command.is_empty()
            || job.command[0].is_empty()
            || job.probe.as_ref().is_some_and(|p| p.is_empty())
            || job.cpu == 0
            || job.memory_mib == 0
            || job.disk_mib == 0
            || job.io_slots == 0
            || job.timeout_seconds == 0
            || job
                .scope
                .as_ref()
                .is_some_and(|s| !registry.scopes.contains_key(s))
            || job.required_output.iter().any(|marker| marker.is_empty())
            || job
                .directories
                .iter()
                .any(|p| !valid_relative(p) || !p.starts_with("target/core-sdk-"))
        {
            return fail(format!("invalid or duplicate job: {}", job.id));
        }
    }
    let mut requirements = BTreeSet::new();
    for req in &registry.requirements {
        if !identifier(&req.id)
            || !requirements.insert(&req.id)
            || req.acceptance.trim().is_empty()
            || req.jobs.is_empty()
            || req.jobs.iter().any(|id| !ids.contains(id))
        {
            return fail(format!("invalid requirement: {}", req.id));
        }
    }
    Ok(registry)
}

fn validate_sources(registry: &Registry) -> Result<()> {
    let covered = |path: &str| {
        valid_relative(path)
            && registry.sources.iter().any(|root| {
                path == root
                    || path
                        .strip_prefix(root)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
    };
    if registry.sources.iter().any(|p| !valid_relative(p))
        || !covered(REGISTRY)
        || registry.shared_sources.iter().any(|p| !covered(p))
        || registry.scopes.iter().any(|(name, paths)| {
            !identifier(name) || paths.is_empty() || paths.iter().any(|p| !covered(p))
        })
    {
        return fail("invalid or untracked verification source scope");
    }
    Ok(())
}

fn validate_scope_dependencies(
    registry: &Registry,
    root: &Path,
    packages: &[MetadataPackage],
) -> Result<()> {
    let relative = |path: &Path| -> Result<String> {
        let path = path
            .strip_prefix(root)
            .map_err(|_| "local dependency outside checkout")?;
        Ok(path.to_str().ok_or("non UTF-8 dependency path")?.to_owned())
    };
    let covered = |path: &str, paths: &[String]| {
        paths.iter().any(|p| {
            path == p
                || path
                    .strip_prefix(p)
                    .is_some_and(|tail| tail.starts_with('/'))
        })
    };
    for (scope, paths) in &registry.scopes {
        let mut inputs = registry.shared_sources.clone();
        inputs.extend(paths.clone());
        for package in packages {
            let manifest = relative(&package.manifest_path)?;
            if !covered(&manifest, &inputs) {
                continue;
            }
            for dependency in &package.dependencies {
                if let Some(path) = &dependency.path {
                    let path = relative(path)?;
                    if !covered(&path, &inputs) {
                        return fail(format!(
                            "scope {scope} omits local dependency {path} of {manifest}"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

// Include names, types and lengths; reject links instead of following them outside the tree.
fn hash_path(base: &Path, relative: &Path, hash: &mut Sha256) -> Result<()> {
    let path = base.join(relative);
    let name = relative.to_str().ok_or("non UTF-8 source path")?;
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            hash.update(b"missing");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() {
        return fail(format!("source symlink is not supported: {name}"));
    }
    if meta.is_file() {
        let bytes = fs::read(path)?;
        hash.update(b"file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            hash.update((meta.mode() & 0o111).to_le_bytes());
        }
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    } else if meta.is_dir() {
        hash.update(b"dir");
        let mut children = fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        children.sort();
        for child in children {
            if child == "target" || child == ".git" {
                continue;
            }
            hash_path(base, &relative.join(child), hash)?;
        }
    } else {
        return fail(format!("unsupported source type: {name}"));
    }
    Ok(())
}

fn source_digest(base: &Path, sources: &[String]) -> Result<String> {
    let mut hash = Sha256::new();
    let mut sources = sources.to_vec();
    sources.sort();
    sources.dedup();
    for source in sources {
        // Reject symlink ancestors as well as symlink leaves.
        let mut part = base.to_owned();
        for c in Path::new(&source).components() {
            part.push(c);
            if fs::symlink_metadata(&part).is_ok_and(|m| m.file_type().is_symlink()) {
                return fail(format!("source contains symlink: {source}"));
            }
        }
        hash_path(base, Path::new(&source), &mut hash)?;
    }
    Ok(hex(&hash.finalize()))
}

fn revision(registry: &Registry) -> Result<Revision> {
    let head = match std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT") {
        Some(path) => {
            snapshot_from_workspace(Path::new(&path))?
                .manifest
                .identity
                .head
        }
        None => git_revision()?,
    };
    let mut environment: Vec<_> = std::env::vars_os()
        .filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            let relevant = matches!(
                name.as_str(),
                "RUSTFLAGS"
                    | "RUSTDOCFLAGS"
                    | "RUSTC"
                    | "RUSTC_WRAPPER"
                    | "RUSTC_WORKSPACE_WRAPPER"
                    | "RUSTUP_TOOLCHAIN"
                    | "CFLAGS"
                    | "CXXFLAGS"
                    | "CC"
                    | "CXX"
                    | "CARGO_INCREMENTAL"
                    | "MACOSX_DEPLOYMENT_TARGET"
            ) || name.starts_with("CARGO_PROFILE_")
                || name.starts_with("CARGO_BUILD_")
                || (name.starts_with("CARGO_TARGET_") && name != "CARGO_TARGET_DIR");
            relevant.then(|| (name, value.to_string_lossy().into_owned()))
        })
        .collect();
    environment.sort();
    let config = sha256(&serde_json::to_vec(&environment)?);
    let mut cargo = child_command("cargo")?;
    cargo.arg("-Vv");
    let (ok, cargo) = bounded(&mut cargo, 20)?;
    if !ok {
        return fail("cannot identify Cargo toolchain");
    }
    let source_sha256 = source_digest(Path::new("."), &registry.sources)?;
    if let Some(path) = std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT")
        && snapshot_from_workspace(Path::new(&path))?
            .manifest
            .identity
            .source_sha256
            != source_sha256
    {
        return fail("immutable snapshot source changed");
    }
    Ok(Revision {
        head,
        source_sha256,
        toolchain: format!(
            "{}\n{}\nconfiguration-sha256={config}",
            text("rustc", &["-Vv"])?.trim(),
            cargo.trim()
        ),
        host: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    })
}

fn snapshot_from_workspace(workspace: &Path) -> Result<crate::coordinator_snapshot::Snapshot> {
    let workspace = workspace.canonicalize()?;
    if workspace != std::env::current_dir()?.canonicalize()? {
        return fail("snapshot workspace does not match the current directory");
    }
    let parent = workspace
        .parent()
        .ok_or("snapshot has no parent")?
        .to_owned();
    let path = parent.join("manifest.json");
    if !fs::symlink_metadata(&path)?.is_file() {
        return fail("invalid snapshot manifest");
    }
    let manifest = serde_json::from_slice(&fs::read(path)?)?;
    Ok(crate::coordinator_snapshot::Snapshot {
        workspace,
        target: parent.join("target"),
        manifest,
    })
}

fn create_snapshot(reg: &Registry, dir: &Path) -> Result<crate::coordinator_snapshot::Snapshot> {
    if std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT").is_some() {
        return fail("cannot create a snapshot from a verification snapshot");
    }
    let rev = revision(reg)?;
    let identity = crate::coordinator_snapshot::SnapshotIdentity {
        head: rev.head,
        source_sha256: rev.source_sha256,
        toolchain: rev.toolchain,
        host: rev.host,
    };
    crate::coordinator_snapshot::create(
        Path::new("."),
        &dir.join("snapshots"),
        &reg.sources,
        &identity,
        source_digest,
    )
}

fn snapshot_run(reg: &Registry, dir: &Path, args: &[String]) -> Result<()> {
    let snapshot = create_snapshot(reg, dir)?;
    crate::coordinator_snapshot::verify(&snapshot, source_digest)?;
    println!("verification snapshot {}", snapshot.workspace.display());
    install_cancellation()?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["coordinator", "run"])
        .args(args)
        .current_dir(&snapshot.workspace)
        .env("VELIQO_COORDINATOR_SNAPSHOT", &snapshot.workspace)
        .env("VELIQO_COORDINATOR_STATE_DIR", dir)
        .env("CARGO_TARGET_DIR", &snapshot.target)
        .spawn()?;
    // Let the inner coordinator stop its process groups and persist checkpoints.
    let mut forwarded = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if CANCELLED.load(Ordering::Relaxed) && !forwarded {
            #[cfg(unix)]
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            #[cfg(not(unix))]
            child.kill()?;
            forwarded = true;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    crate::coordinator_snapshot::verify(&snapshot, source_digest)?;
    if !status.success() {
        return fail("snapshot verification incomplete; inspect coordinator status and logs");
    }
    Ok(())
}

fn job_sources(registry: &Registry, job: &Job) -> Result<Vec<String>> {
    match &job.scope {
        None => Ok(registry.sources.clone()),
        Some(scope) => {
            let mut paths = registry.shared_sources.clone();
            paths.extend(
                registry
                    .scopes
                    .get(scope)
                    .ok_or("unknown job scope")?
                    .clone(),
            );
            Ok(paths)
        }
    }
}

fn job_revision(registry: &Registry, job: &Job, full: &Revision) -> Result<Revision> {
    let mut rev = full.clone();
    if job.scope.is_some() {
        rev.source_sha256 = source_digest(Path::new("."), &job_sources(registry, job)?)?;
    }
    let version_args: Option<&[&str]> = match job.id.as_str() {
        "format" | "workspace-format" => Some(&["rustfmt", "--version"]),
        "fuzz-safety" | "fuzz-journal" => Some(&["cargo", "+nightly", "fuzz", "--version"]),
        "mutations" => Some(&["cargo", "mutants", "--version"]),
        "kani-domain" | "kani-core" | "kani-persistence" => Some(&["cargo", "kani", "--version"]),
        "tla" => Some(&["java", "--version"]),
        _ => None,
    };
    if let Some(args) = version_args {
        let version = (|| -> Result<String> {
            let mut cmd = child_command(args[0])?;
            cmd.args(&args[1..]);
            let (ok, output) = bounded(&mut cmd, 20)?;
            Ok(format!("{ok}:{}", output.trim()))
        })()
        .unwrap_or_else(|_| "unavailable".into());
        rev.toolchain.push_str(&format!(
            "\n{}={}",
            args.join(" "),
            sha256(version.as_bytes())
        ));
    }
    if job.exclusive {
        rev.host
            .push_str(&format!("\nbenchmark={}", benchmark_host()));
    }
    Ok(rev)
}

fn state_dir() -> Result<PathBuf> {
    if std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT").is_some() {
        let dir = PathBuf::from(
            std::env::var_os("VELIQO_COORDINATOR_STATE_DIR")
                .ok_or("snapshot state directory missing")?,
        );
        if !dir.is_absolute() || !dir.join("logs").is_dir() {
            return fail("invalid snapshot state directory");
        }
        return Ok(dir);
    }
    let common = text(
        "git",
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let dir = Path::new(common.trim()).join("veliqo-core-sdk");
    fs::create_dir_all(dir.join("logs"))?;
    Ok(dir)
}

#[cfg_attr(not(unix), allow(dead_code))]
struct Lock(File);

impl Lock {
    #[cfg_attr(not(unix), allow(unreachable_code, unused_variables))]
    fn acquire(dir: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("state.lock"))?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // The kernel releases this lock if the coordinator exits.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(not(unix))]
        return fail("coordinator requires Unix file locking");
        Ok(Self(file))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

fn load(dir: &Path) -> Result<State> {
    let path = dir.join("state.json");
    if !path.try_exists()? {
        return Ok(State {
            schema: 1,
            ..State::default()
        });
    }
    let state: State = serde_json::from_slice(&fs::read(path)?)?;
    if state.schema != 1 {
        return fail("unsupported coordinator state schema");
    }
    Ok(state)
}

fn save(dir: &Path, state: &State) -> Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, state)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join("state.json"))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn alive(pid: u32) -> bool {
    // PID zero never identifies a coordinator or child process.
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        let result = unsafe { libc::kill(pid as i32, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn recover(state: &mut State) -> bool {
    let mut changed = false;
    for record in state.records.values_mut() {
        if record.outcome == Outcome::Running
            && !record.owner_pid.is_some_and(alive)
            && !record.child_pid.is_some_and(alive)
        {
            record.outcome = Outcome::Interrupted;
            record.detail = "coordinator exited before recording a result; rerun required".into();
            record.owner_pid = None;
            record.child_pid = None;
            changed = true;
        }
    }
    changed
}

fn key(job: &Job, rev: &Revision) -> Result<String> {
    // Identical commands on identical inputs share a result even under different IDs.
    Ok(sha256(&serde_json::to_vec(&(
        "isolated-builds-v2",
        &job.command,
        &job.probe,
        job.min_tests,
        &job.required_tests,
        &job.required_output,
        job.min_proofs,
        job.min_mutants,
        job.exclusive,
        job.cpu,
        job.memory_mib,
        job.disk_mib,
        job.io_slots,
        &job.directories,
        rev,
    ))?))
}

fn hardware() -> (usize, usize) {
    let cpu = std::thread::available_parallelism().map_or(1, usize::from);
    #[cfg(target_os = "macos")]
    let bytes = text("sysctl", &["-n", "hw.memsize"])
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    #[cfg(target_os = "linux")]
    let bytes = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse::<usize>().ok())
                .map(|n| n.saturating_mul(1024))
        })
        .unwrap_or(0);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let bytes: usize = 0;
    (cpu, bytes / (1024 * 1024))
}

fn benchmark_host() -> &'static str {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let identify = |program: &str, args: &[&str]| {
            text(program, args)
                .map(|value| value.trim().to_owned())
                .unwrap_or_else(|_| "unknown".into())
        };
        #[cfg(target_os = "macos")]
        let platform = format!(
            "{} {} {} {}",
            identify("sysctl", &["-n", "machdep.cpu.brand_string"]),
            identify("sysctl", &["-n", "hw.model"]),
            identify("sw_vers", &["-buildVersion"]),
            identify("uname", &["-r"])
        );
        #[cfg(target_os = "linux")]
        let platform = format!(
            "{} {}",
            fs::read_to_string("/proc/cpuinfo")
                .ok()
                .and_then(|value| value
                    .lines()
                    .find(|line| line.starts_with("model name"))
                    .map(str::to_owned))
                .unwrap_or_else(|| "unknown".into()),
            identify("uname", &["-r"])
        );
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let platform = identify("uname", &["-r"]);
        let (cpu, memory) = hardware();
        format!("{platform} cpu={cpu} memory_mib={memory}")
    })
}

fn benchmark_load_limit() -> f64 {
    (hardware().0 as f64 / 2.0).max(1.0)
}

#[derive(Clone, Copy, Debug)]
struct Resources {
    cpu: usize,
    memory_mib: usize,
    disk_mib: usize,
    io_slots: usize,
}

impl Resources {
    fn fits(self, used: Self, capacity: Self) -> bool {
        self.cpu <= capacity.cpu.saturating_sub(used.cpu)
            && self.memory_mib <= capacity.memory_mib.saturating_sub(used.memory_mib)
            && self.disk_mib <= capacity.disk_mib.saturating_sub(used.disk_mib)
            && self.io_slots <= capacity.io_slots.saturating_sub(used.io_slots)
    }

    fn add(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.saturating_add(other.cpu),
            memory_mib: self.memory_mib.saturating_add(other.memory_mib),
            disk_mib: self.disk_mib.saturating_add(other.disk_mib),
            io_slots: self.io_slots.saturating_add(other.io_slots),
        }
    }

    const ZERO: Self = Self {
        cpu: 0,
        memory_mib: 0,
        disk_mib: 0,
        io_slots: 0,
    };
}

impl From<&Job> for Resources {
    fn from(job: &Job) -> Self {
        Self {
            cpu: job.cpu,
            memory_mib: job.memory_mib,
            disk_mib: job.disk_mib,
            io_slots: job.io_slots,
        }
    }
}

impl From<&Record> for Resources {
    fn from(record: &Record) -> Self {
        Self {
            cpu: record.cpu,
            memory_mib: record.memory_mib,
            disk_mib: record.disk_mib,
            io_slots: record.io_slots,
        }
    }
}

fn available_disk_mib(path: &Path) -> Result<usize> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let path = CString::new(path.as_os_str().as_bytes())?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let bytes = u128::from(stat.f_bavail as u64) * u128::from(stat.f_frsize as u64);
        Ok((bytes / (1024 * 1024)).min(usize::MAX as u128) as usize)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        fail("disk capacity detection requires Unix")
    }
}

pub(crate) fn load_average() -> Result<f64> {
    #[cfg(unix)]
    {
        let mut load = [0.0; 1];
        if unsafe { libc::getloadavg(load.as_mut_ptr(), 1) } != 1 {
            return fail("cannot measure host load");
        }
        Ok(load[0])
    }
    #[cfg(not(unix))]
    fail("load measurement requires Unix")
}

fn limits(args: &[String]) -> Result<Resources> {
    let (cpu, memory) = hardware();
    if memory == 0 {
        return fail("cannot determine available hardware memory");
    }
    let c = option(args, "--cpu")
        .map(str::parse)
        .transpose()?
        .unwrap_or(cpu);
    let m = option(args, "--memory-mib")
        .map(str::parse)
        .transpose()?
        .unwrap_or((memory / 2).min(8192));
    if c == 0 || m == 0 || c > cpu || m > memory {
        return fail("resource limits must be positive and within detected hardware");
    }
    let free = available_disk_mib(Path::new("."))?;
    let disk = option(args, "--disk-mib")
        .map(str::parse)
        .transpose()?
        .unwrap_or((free / 2).min(32768));
    let io = option(args, "--io-slots")
        .map(str::parse)
        .transpose()?
        .unwrap_or(4);
    if disk == 0 || disk > free || io == 0 {
        return fail("disk and I/O limits must be positive and disk must fit available space");
    }
    Ok(Resources {
        cpu: c,
        memory_mib: m,
        disk_mib: disk,
        io_slots: io,
    })
}

fn attestation_key(requirement: &str, rev: &Revision) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(&(requirement, rev))?))
}

fn valid_attestation(record: &Attestation, req: &Requirement, rev: &Revision) -> bool {
    if record.reviewer.trim().is_empty()
        || record.artifact.len() > 1024 * 1024
        || sha256(record.artifact.as_bytes()) != record.artifact_sha256
    {
        return false;
    }
    serde_json::from_str::<Evidence>(&record.artifact).is_ok_and(|e| {
        e.schema == 1
            && e.requirement == req.id
            && e.head == rev.head
            && e.source_sha256 == rev.source_sha256
            && e.result == "passed"
            && !e.evidence.trim().is_empty()
    })
}

fn attest(reg: &Registry, dir: &Path, args: &[String]) -> Result<()> {
    use std::io::Read;
    if args.len() != 4
        || args[2] != "--reviewed-by"
        || args[3].trim().is_empty()
        || args[3].len() > 128
        || args[3].chars().any(char::is_control)
    {
        return fail("attest requires requirement, evidence JSON and --reviewed-by reviewer");
    }
    let req = reg
        .requirements
        .iter()
        .find(|r| r.id == args[0])
        .ok_or("unknown requirement")?;
    if req.manual.is_none() {
        return fail("requirement does not accept manual evidence");
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(&args[1])?;
    if !file.metadata()?.is_file() {
        return fail("evidence must be a regular file");
    }
    let mut artifact = String::new();
    file.take(1024 * 1024 + 1).read_to_string(&mut artifact)?;
    let record = Attestation {
        reviewer: args[3].clone(),
        artifact_sha256: sha256(artifact.as_bytes()),
        artifact,
    };
    let rev = revision(reg)?;
    if !valid_attestation(&record, req, &rev) {
        return fail(
            "evidence must identify this requirement and revision and report a passed review",
        );
    }
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    for id in &req.jobs {
        let job = reg.jobs.iter().find(|j| &j.id == id).ok_or("unknown job")?;
        if !state
            .records
            .get(&key(job, &job_revision(reg, job, &rev)?)?)
            .is_some_and(|r| r.outcome == Outcome::Passed)
        {
            return fail(format!("automated job {id} must pass before attestation"));
        }
    }
    if revision(reg)? != rev {
        return fail("source changed during attestation");
    }
    state
        .attestations
        .insert(attestation_key(&req.id, &rev)?, record);
    save(dir, &state)?;
    println!("recorded reviewed evidence for {}", req.id);
    Ok(())
}

fn status(reg: &Registry, dir: &Path) -> Result<()> {
    let rev = revision(reg)?;
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    if recover(&mut state) {
        save(dir, &state)?;
    }
    println!("revision {} source {}", rev.head, rev.source_sha256);
    let mut passed = BTreeSet::new();
    for job in &reg.jobs {
        let k = key(job, &job_revision(reg, job, &rev)?)?;
        let current = state.records.get(&k);
        let label = current.map_or_else(
            || {
                if state.records.values().any(|r| r.job == job.id) {
                    "stale"
                } else {
                    "pending"
                }
                .to_owned()
            },
            |r| format!("{:?}: {}", r.outcome, r.detail),
        );
        if current.is_some_and(|r| r.outcome == Outcome::Passed) {
            passed.insert(job.id.clone());
        }
        println!("job {}: {label}", job.id);
    }
    for req in &reg.requirements {
        let attested = state
            .attestations
            .get(&attestation_key(&req.id, &rev)?)
            .is_some_and(|a| valid_attestation(a, req, &rev));
        let complete =
            (req.manual.is_none() || attested) && req.jobs.iter().all(|id| passed.contains(id));
        println!(
            "requirement {}: {} — {}",
            req.id,
            if complete { "passed" } else { "partial" },
            req.acceptance
        );
        if let Some(reason) = &req.manual
            && !attested
        {
            println!("  evidence needed: {reason}");
        }
    }
    for (path, owner) in &state.claims {
        println!("claim {path}: {owner}");
    }
    Ok(())
}

fn mission_plan(
    reg: &Registry,
    dir: &Path,
) -> Result<Vec<crate::coordinator_missions::PlannedTask>> {
    let rev = revision(reg)?;
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    if recover(&mut state) {
        save(dir, &state)?;
    }
    let mut passed = BTreeSet::new();
    for job in &reg.jobs {
        if state
            .records
            .get(&key(job, &job_revision(reg, job, &rev)?)?)
            .is_some_and(|record| record.outcome == Outcome::Passed)
        {
            passed.insert(job.id.clone());
        }
    }
    let mut completed = BTreeSet::new();
    for req in &reg.requirements {
        let reviewed = req.manual.is_none()
            || state
                .attestations
                .get(&attestation_key(&req.id, &rev)?)
                .is_some_and(|a| valid_attestation(a, req, &rev));
        if reviewed && req.jobs.iter().all(|job| passed.contains(job)) {
            completed.insert(req.id.clone());
        }
    }
    drop(_lock);
    crate::coordinator_missions::plan(&passed, &completed)
}

fn mission_status(reg: &Registry, dir: &Path) -> Result<()> {
    for task in mission_plan(reg, dir)? {
        println!(
            "{}: {:?}; requirements={:?}; jobs={:?}; waiting={:?}",
            task.task.id,
            task.status,
            task.missing_requirements,
            task.missing_jobs,
            task.waiting_on
        );
        if let Some(reason) = task.task.external {
            println!("  external evidence: {reason}");
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct WorkerCheckout {
    snapshot: PathBuf,
    worktree: PathBuf,
}

fn mission_checkout(reg: &Registry, dir: &Path, task_id: &str) -> Result<()> {
    use crate::coordinator_missions::TaskStatus;
    let task = mission_plan(reg, dir)?
        .into_iter()
        .find(|task| task.task.id == task_id)
        .ok_or("unknown mission task")?;
    if matches!(task.status, TaskStatus::Waiting | TaskStatus::Complete) {
        return fail(format!("mission {task_id} is {:?}", task.status));
    }
    let owner = format!("mission-{task_id}");
    let mut claims = vec![owner];
    claims.extend(task.task.owned_paths);
    claim(dir, &claims, false)?;
    let result = (|| -> Result<()> {
        let snapshot = create_snapshot(reg, dir)?;
        let worktree = worker_checkout(dir, task_id, &snapshot)?;
        println!(
            "mission source {}",
            snapshot.manifest.identity.source_sha256
        );
        println!("mission checkout {}", worktree.display());
        Ok(())
    })();
    if result.is_err() {
        claim(dir, &claims, true)?;
    }
    result
}

fn mission_integrate(reg: &Registry, dir: &Path, task_id: &str, digest: &str) -> Result<()> {
    if !identifier(task_id) || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return fail("mission integrate requires a task and full source digest");
    }
    let task = mission_plan(reg, dir)?
        .into_iter()
        .find(|task| task.task.id == task_id)
        .ok_or("unknown mission task")?;
    let checkpoint = dir
        .join("missions")
        .join(task_id)
        .join(format!("checkout-{digest}.json"));
    let saved: WorkerCheckout = serde_json::from_slice(&fs::read(checkpoint)?)?;
    let snapshots = fs::canonicalize(dir.join("snapshots"))?;
    let expected = saved.snapshot.clone();
    if expected.file_name().and_then(|name| name.to_str()) != Some("workspace")
        || expected.parent().and_then(Path::parent) != Some(snapshots.as_path())
        || !saved.worktree.join(".git").is_file()
    {
        return fail("invalid mission checkout checkpoint");
    }
    let manifest = serde_json::from_slice(&fs::read(
        expected
            .parent()
            .ok_or("invalid snapshot path")?
            .join("manifest.json"),
    )?)?;
    let original = crate::coordinator_snapshot::Snapshot {
        workspace: expected.clone(),
        target: expected
            .parent()
            .ok_or("invalid snapshot path")?
            .join("target"),
        manifest,
    };
    crate::coordinator_snapshot::verify(&original, source_digest)?;
    if original.manifest.identity.source_sha256 != digest {
        return fail("mission source digest changed");
    }
    let worker = crate::coordinator_snapshot::Snapshot {
        workspace: saved.worktree,
        target: original.target,
        manifest: original.manifest,
    };
    let owner = format!("mission-{task_id}");
    let _execution_guard = crate::coordinator_missions::execution_guard(dir, task_id)?;
    let _lock = Lock::acquire(dir)?;
    let state = load(dir)?;
    if task
        .task
        .owned_paths
        .iter()
        .any(|path| state.claims.get(path) != Some(&owner))
    {
        return fail("mission integration requires all original ownership claims");
    }
    let changes = crate::coordinator_integration::integrate(Path::new("."), &worker, |path| {
        owned_scope(path)
            && task.task.owned_paths.iter().any(|scope| {
                path == scope
                    || path
                        .strip_prefix(scope)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
    })?;
    drop(_lock);
    println!("integrated {} files for {task_id}", changes.len());
    let mut claims = vec![owner];
    claims.extend(task.task.owned_paths);
    claim(dir, &claims, true)?;
    let mut jobs = BTreeSet::new();
    for requirement in &reg.requirements {
        if task.task.requirements.contains(&requirement.id) {
            jobs.extend(requirement.jobs.iter().cloned());
        }
    }
    snapshot_run(reg, dir, &jobs.into_iter().collect::<Vec<_>>())
}

#[cfg_attr(not(unix), allow(unreachable_code))]
fn worker_checkout(
    dir: &Path,
    task: &str,
    snapshot: &crate::coordinator_snapshot::Snapshot,
) -> Result<PathBuf> {
    if !identifier(task) {
        return fail("invalid mission task");
    }
    let _lock = Lock::acquire(dir)?;
    let checkpoints = dir.join("missions").join(task);
    fs::create_dir_all(&checkpoints)?;
    let checkpoint = checkpoints.join(format!(
        "checkout-{}.json",
        snapshot.manifest.identity.source_sha256
    ));
    if checkpoint.try_exists()? {
        let saved: WorkerCheckout = serde_json::from_slice(&fs::read(&checkpoint)?)?;
        if saved.snapshot != snapshot.workspace || !saved.worktree.join(".git").is_file() {
            return fail("invalid mission checkout checkpoint");
        }
        return Ok(saved.worktree);
    }
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("home directory unavailable")?);
    let parent = home.join(".codex/worktrees");
    fs::create_dir_all(&parent)?;
    let staging = tempfile::Builder::new()
        .prefix(&format!("veliqo-{task}-"))
        .tempdir_in(&parent)?;
    let parent = staging.keep();
    let worktree = parent.join("veliqo");
    let status = Command::new("git")
        .args(["worktree", "add", "--detach", "--no-checkout"])
        .arg(&worktree)
        .arg(&snapshot.manifest.identity.head)
        .status()?;
    if !status.success() {
        return fail(format!(
            "cannot create mission worktree at {}",
            worktree.display()
        ));
    }
    println!("mission worktree {}", worktree.display());
    #[cfg(unix)]
    crate::coordinator_snapshot::materialize(snapshot, &worktree, source_digest)?;
    #[cfg(not(unix))]
    return fail("mission checkout requires Unix");
    let saved = WorkerCheckout {
        snapshot: snapshot.workspace.clone(),
        worktree: worktree.clone(),
    };
    let mut temp = tempfile::NamedTempFile::new_in(&checkpoints)?;
    serde_json::to_writer_pretty(&mut temp, &saved)?;
    temp.as_file().sync_all()?;
    temp.persist(&checkpoint)?;
    File::open(&checkpoints)?.sync_all()?;
    Ok(worktree)
}

struct VerificationProcess(Child);

impl Drop for VerificationProcess {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        unsafe {
            // The snapshot runner forwards termination to its coordinator,
            // which persists checkpoints and stops its separate job groups.
            libc::kill(self.0.id() as i32, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = self.0.kill();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = stop(&mut self.0);
    }
}

fn mission_run(dir: &Path, args: &[String]) -> Result<()> {
    use crate::coordinator_missions::{self as missions, AttemptStatus, TaskStatus};
    let adapter = if let Some(path) = option(args, "--adapter") {
        Some(std::env::current_dir()?.join(path))
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("codex"))
                .find(|path| path.is_file())
        })
    };
    if adapter.as_ref().is_some_and(|path| !path.is_file()) {
        return fail("mission adapter must be a local executable");
    }
    let timeout = option(args, "--timeout-seconds")
        .map(str::parse)
        .transpose()?
        .unwrap_or(3600);
    if timeout == 0
        || !args.len().is_multiple_of(2)
        || args.as_chunks::<2>().0.iter().any(|pair| {
            !matches!(
                pair[0].as_str(),
                "--adapter" | "--timeout-seconds" | "--budget-seconds"
            )
        })
    {
        return fail(
            "mission run accepts --adapter PATH, --timeout-seconds N and --budget-seconds N",
        );
    }
    let budget: Option<u64> = option(args, "--budget-seconds")
        .map(str::parse)
        .transpose()?;
    if budget == Some(0) {
        return fail("mission budget must be positive");
    }
    install_cancellation()?;
    let started = Instant::now();
    // Verification uses its own snapshot while the mission planner can dispatch
    // failures from existing or newly completed checks.
    let verify_args =
        budget.map_or_else(Vec::new, |n| vec!["--budget-seconds".into(), n.to_string()]);
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["coordinator", "snapshot-run", "all"])
        .args(&verify_args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut verification = VerificationProcess(command.spawn()?);
    let mut verification_running = true;
    let mut attempted = BTreeSet::new();
    let mut last_checkpoint = None;
    loop {
        if cancelled() || budget.is_some_and(|n| started.elapsed() >= Duration::from_secs(n)) {
            break;
        }
        if verification_running && let Some(status) = verification.0.try_wait()? {
            verification_running = false;
            if !status.success() {
                eprintln!("background verification incomplete; inspect coordinator status");
            }
        }
        let checkpoint = fs::metadata(dir.join("state.json"))
            .and_then(|metadata| metadata.modified())
            .ok();
        if verification_running && last_checkpoint == Some(checkpoint) {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        last_checkpoint = Some(checkpoint);
        let current = registry()?;
        let plan = mission_plan(&current, dir)?;
        let mut selected = None;
        for task in plan {
            if task.status != TaskStatus::Ready {
                continue;
            }
            // Only dispatch failures. Pending and blocked jobs need verification or external evidence.
            let rev = revision(&current)?;
            let mut failed = false;
            for id in &task.missing_jobs {
                let job = current
                    .jobs
                    .iter()
                    .find(|job| &job.id == id)
                    .ok_or("missing job")?;
                failed |= outcome(dir, job, &job_revision(&current, job, &rev)?)?
                    == Some(Outcome::Failed);
            }
            if failed
                && let Some(approach) = missions::next_approach(&task, dir)?
                && attempted.insert((task.task.id.clone(), approach.clone()))
            {
                selected = Some((task, approach));
                break;
            }
        }
        let Some((task, approach)) = selected else {
            if verification_running {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            break;
        };
        let Some(adapter) = adapter.as_ref() else {
            if verification_running {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            eprintln!("no local mission adapter available; set --adapter PATH");
            break;
        };
        let owner = format!("mission-{}", task.task.id);
        let mut claim_args = vec![owner.clone()];
        claim_args.extend(task.task.owned_paths.clone());
        if let Err(error) = claim(dir, &claim_args, false) {
            eprintln!("{} waiting for ownership: {error}", task.task.id);
            last_checkpoint = None;
            continue;
        }
        let result = (|| -> Result<()> {
            let snapshot = create_snapshot(&current, dir)?;
            let worktree = worker_checkout(dir, &task.task.id, &snapshot)?;
            let attempt = missions::execute(
                &task,
                &worktree,
                dir,
                adapter,
                &approach,
                &snapshot.manifest.identity.source_sha256,
                &task.task.owned_paths,
                budget.map_or(timeout, |n| {
                    timeout.min(n.saturating_sub(started.elapsed().as_secs()).max(1))
                }),
            )?;
            if attempt.status == AttemptStatus::Proposed {
                let _execution_guard = missions::execution_guard(dir, &task.task.id)?;
                let worker = crate::coordinator_snapshot::Snapshot {
                    workspace: worktree,
                    target: snapshot.target,
                    manifest: snapshot.manifest,
                };
                let _lock = Lock::acquire(dir)?;
                let state = load(dir)?;
                let changes =
                    crate::coordinator_integration::integrate(Path::new("."), &worker, |path| {
                        owned_scope(path)
                            && state.claims.iter().any(|(scope, task)| {
                                task == &owner
                                    && (path == scope
                                        || path
                                            .strip_prefix(scope)
                                            .is_some_and(|tail| tail.starts_with('/')))
                            })
                    })?;
                drop(_lock);
                println!("integrated {} files for {}", changes.len(), task.task.id);
                let mut jobs = BTreeSet::new();
                for req in &current.requirements {
                    if task.task.requirements.contains(&req.id) {
                        jobs.extend(req.jobs.iter().cloned());
                    }
                }
                let mut verify: Vec<_> = jobs.into_iter().collect();
                verify.extend(verify_args.clone());
                if let Err(error) = snapshot_run(&current, dir, &verify) {
                    eprintln!(
                        "targeted verification incomplete for {}: {error}",
                        task.task.id
                    );
                }
            }
            Ok(())
        })();
        claim(dir, &claim_args, true)?;
        result?;
        last_checkpoint = None;
    }
    let current = registry()?;
    mission_status(&current, dir)?;
    if mission_plan(&current, dir)?
        .iter()
        .any(|task| task.status != TaskStatus::Complete)
    {
        return fail("Core and SDK missions remain incomplete; inspect mission status");
    }
    Ok(())
}

fn claim(dir: &Path, args: &[String], release: bool) -> Result<()> {
    let (owner, paths) = args
        .split_first()
        .ok_or("claim/release requires task and paths")?;
    if !identifier(owner) || paths.is_empty() || paths.iter().any(|p| !owned_scope(p)) {
        return fail("invalid task or path outside Core/SDK scope");
    }
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    for path in paths {
        if release {
            if state.claims.get(path) != Some(owner) {
                return fail(format!("task {owner} does not own {path}"));
            }
        } else if let Some((other, task)) = state
            .claims
            .iter()
            .find(|(other, task)| overlaps(path, other) && *task != owner)
        {
            return fail(format!("{path} conflicts with {other} owned by {task}"));
        }
    }
    for path in paths {
        if release {
            state.claims.remove(path);
        } else {
            state.claims.insert(path.clone(), owner.clone());
        }
    }
    save(dir, &state)?;
    println!(
        "{} {} paths for {owner}",
        if release { "released" } else { "claimed" },
        paths.len()
    );
    Ok(())
}

fn child_command(program: &str) -> Result<Command> {
    let mut command = Command::new(program);
    if program == "cargo" {
        // `cargo run` puts the selected toolchain's bin directory first on
        // PATH. Restore the rustup proxy for nested `cargo +nightly` jobs.
        let proxy_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".cargo/bin"))
            .filter(|dir| dir.join("rustup").is_file() && dir.join("cargo").is_file());
        if let Some(dir) = proxy_dir {
            let mut paths = vec![dir.clone()];
            if let Some(path) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&path).filter(|p| p != &dir));
            }
            command.env("PATH", std::env::join_paths(paths)?);
        }
    }
    Ok(command)
}

fn probe(job: &Job) -> Result<Option<String>> {
    if matches!(
        job.id.as_str(),
        "native-access" | "codec-bench" | "document-access" | "efficiency-bench"
    ) && !cfg!(target_os = "macos")
    {
        return Ok(Some("native APFS verification requires macOS".into()));
    }
    let Some(probe) = &job.probe else {
        return Ok(None);
    };
    let mut cmd = child_command(&probe[0])?;
    cmd.args(&probe[1..]);
    match bounded(&mut cmd, 20) {
        Ok((true, _)) => Ok(None),
        Ok((false, _)) => Ok(Some(format!(
            "prerequisite unavailable: {}",
            probe.join(" ")
        ))),
        Err(e) => Ok(Some(format!(
            "prerequisite failed: {}: {e}",
            probe.join(" ")
        ))),
    }
}

fn test_packages(args: &[&str]) -> Option<BTreeSet<String>> {
    if args.first() != Some(&"test") {
        return None;
    }
    let mut packages = BTreeSet::new();
    if args.contains(&"--workspace") || args.contains(&"--all") {
        return Some(packages);
    }
    let mut i = 1;
    while i < args.len() {
        let value = if matches!(args[i], "-p" | "--package") {
            i += 1;
            args.get(i).copied()
        } else {
            args[i]
                .strip_prefix("--package=")
                .or_else(|| args[i].strip_prefix("-p="))
        };
        if let Some(value) = value {
            packages.insert(value.split('@').next().unwrap_or(value).to_owned());
        }
        i += 1;
    }
    Some(packages)
}

fn overlapping_tests(a: &[&str], b: &[&str]) -> bool {
    match (test_packages(a), test_packages(b)) {
        (Some(a), Some(b)) => a.is_empty() || b.is_empty() || !a.is_disjoint(&b),
        _ => false,
    }
}

fn command_args(job: &Job) -> Vec<&str> {
    process_args(&job.command)
}

fn process_args(command: &[String]) -> Vec<&str> {
    command
        .iter()
        .skip(1)
        .map(String::as_str)
        .filter(|s| !s.starts_with('+'))
        .collect()
}

// Exclusive measurements must not overlap known verification workloads outside
// the coordinator. Cargo's own `xtask coordinator` wrapper is not a workload.
fn verification_load(program: &str, args: &[&str]) -> bool {
    if program.starts_with("bench_") {
        return true;
    }
    match program {
        "cargo" => args.first().is_some_and(|arg| {
            matches!(
                *arg,
                "test" | "build" | "check" | "clippy" | "run" | "bench"
            )
        }),
        "cargo-fuzz" | "cargo-mutants" | "cargo-kani" | "kani-driver" | "cbmc" | "rustc"
        | "java" => true,
        "xtask" => args.starts_with(&["verify", "formal"]),
        _ => false,
    }
}

fn external_benchmark(program: &str, args: &[&str]) -> bool {
    program.starts_with("bench_")
        || (program == "cargo"
            && args.first() == Some(&"run")
            && args
                .windows(2)
                .any(|w| w[0] == "--example" && w[1].starts_with("bench_")))
}

fn external_tool_conflict(id: &str, program: &str, args: &[&str]) -> bool {
    // Cargo subcommands run as separate executables. Flags may differ between
    // invocations of the same expensive tool, so compare the operation too.
    if id == "mutations" && program == "cargo-mutants" {
        return true;
    }
    if id.starts_with("kani-") && matches!(program, "cargo-kani" | "kani-driver") {
        return true;
    }
    if id.starts_with("fuzz-") && program == "cargo-fuzz" {
        let target = match id {
            "fuzz-safety" => "safety_certificate",
            "fuzz-journal" => "journal_recovery",
            _ => return false,
        };
        return args.windows(2).any(|w| w == ["fuzz", "run"]) && args.contains(&target);
    }
    false
}

fn ancestors(processes: &str, mut pid: u32) -> BTreeSet<u32> {
    let parents: BTreeMap<u32, u32> = processes
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect();
    let mut result = BTreeSet::new();
    while let Some(&parent) = parents.get(&pid) {
        if parent == 0 || !result.insert(parent) {
            break;
        }
        pid = parent;
    }
    result
}

fn managed_processes(processes: &str, roots: BTreeSet<u32>) -> BTreeSet<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for line in processes.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(pid), Some(parent)) = (
            fields.next().and_then(|s| s.parse().ok()),
            fields.next().and_then(|s| s.parse().ok()),
        ) {
            children.entry(parent).or_default().push(pid);
        }
    }
    let mut managed = roots.clone();
    let mut pending: Vec<u32> = roots.into_iter().collect();
    while let Some(parent) = pending.pop() {
        if let Some(children) = children.get(&parent) {
            for &child in children {
                if managed.insert(child) {
                    pending.push(child);
                }
            }
        }
    }
    managed
}

fn process_directory(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/usr/sbin/lsof")
            .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout)
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix('n').map(PathBuf::from))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

fn separate_workspace(current: Option<&Path>, other: Option<&Path>, args: &[&str]) -> bool {
    // Unknown working-directory overrides must remain conservatively conflicting.
    if args
        .iter()
        .any(|arg| *arg == "-C" || arg.starts_with("-C="))
    {
        return false;
    }
    fn workspace(path: &Path) -> Option<PathBuf> {
        let path = path.canonicalize().ok()?;
        path.ancestors().find_map(|dir| {
            let manifest = fs::read_to_string(dir.join("Cargo.toml")).ok()?;
            manifest
                .lines()
                .any(|line| line.trim() == "[workspace]")
                .then(|| dir.to_path_buf())
        })
    }
    let other = if let Some(manifest) = args
        .windows(2)
        .find_map(|pair| (pair[0] == "--manifest-path").then_some(pair[1]))
        .or_else(|| {
            args.iter()
                .find_map(|arg| arg.strip_prefix("--manifest-path="))
        }) {
        let manifest = Path::new(manifest);
        let path = if manifest.is_absolute() {
            manifest.to_path_buf()
        } else if let Some(other) = other {
            other.join(manifest)
        } else {
            return false;
        };
        let Ok(path) = path.canonicalize() else {
            return false;
        };
        path.parent().and_then(workspace)
    } else {
        other.and_then(workspace)
    };
    match (current.and_then(workspace), other) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

fn coordinator_wrapper(program: &str, args: &[&str]) -> bool {
    program == "cargo"
        && args.contains(&"coordinator")
        && (args.first() == Some(&"xtask")
            || (args.first() == Some(&"run") && args.contains(&"xtask")))
}

// Checks jobs started outside this coordinator as well as its own checkpoints.
// Such jobs cannot supply trusted evidence until they are rerun here.
fn external_running(job: &Job, dir: &Path) -> Result<Option<u32>> {
    let roots = {
        let _lock = Lock::acquire(dir)?;
        load(dir)?
            .records
            .values()
            .filter(|r| r.outcome == Outcome::Running)
            .filter_map(|r| r.child_pid)
            .collect()
    };
    let processes = text("ps", &["-axo", "pid=,ppid=,command="])?;
    let parents = ancestors(&processes, std::process::id());
    // Managed descendants are already covered by reservations and conflict
    // checks in start(), including subprocesses of mutation and proof tools.
    let managed = managed_processes(&processes, roots);
    let expected = command_args(job);
    for line in processes.lines() {
        let mut words = line.split_whitespace();
        let Some(pid) = words.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let _ = words.next(); // parent PID
        let Some(program) = words
            .next()
            .and_then(|s| Path::new(s).file_name())
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        if pid == std::process::id() || managed.contains(&pid) {
            continue;
        }
        let args: Vec<&str> = words.filter(|s| !s.starts_with('+')).collect();
        if parents.contains(&pid) && coordinator_wrapper(program, &args) {
            continue;
        }
        let formal = job.id.starts_with("kani-") || job.id == "tla";
        if (job.exclusive && verification_load(program, &args))
            || external_benchmark(program, &args)
            || external_tool_conflict(&job.id, program, &args)
            || (formal && program == "just" && args.first() == Some(&"formal"))
            || (job.id == "tla" && program == "xtask" && args.starts_with(&["verify", "formal"]))
            || (program == "cargo"
                && (args.starts_with(&expected) || overlapping_tests(&expected, &args))
                && !(std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT").is_some()
                    && separate_workspace(
                        std::env::current_dir().ok().as_deref(),
                        process_directory(pid).as_deref(),
                        &args,
                    )))
        {
            return Ok(Some(pid));
        }
    }
    Ok(None)
}

struct Active {
    child: Child,
    // Keep mutation input isolated from both development and sealed snapshots.
    _scratch: Option<tempfile::TempDir>,
    key: String,
    job: String,
    revision: Revision,
    started: Instant,
    timeout: Duration,
    benchmark_load_limit: Option<f64>,
}

fn tools_conflict(a: &Job, b: &Job) -> bool {
    a.exclusive || b.exclusive || (a.id.starts_with("kani-") && b.id.starts_with("kani-"))
}

impl Drop for Active {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = stop(&mut self.child);
        }
    }
}

fn prepare_directories(job: &Job) -> Result<()> {
    for path in &job.directories {
        let mut current = PathBuf::new();
        for component in Path::new(path).components() {
            current.push(component);
            if fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
                return fail(format!("refusing symlink in output directory: {path}"));
            }
        }
        fs::create_dir_all(path)?;
    }
    Ok(())
}

fn passed_tests(path: &Path) -> Result<(usize, BTreeSet<String>)> {
    use std::io::BufRead;
    let mut count = 0usize;
    let mut names = BTreeSet::new();
    for line in std::io::BufReader::new(File::open(path)?).lines() {
        let line = line?;
        if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|s| s.strip_suffix(" ... ok"))
        {
            names.insert(name.to_owned());
        }
        if let Some(number) = line
            .strip_prefix("test result: ok. ")
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<usize>().ok())
        {
            count = count.saturating_add(number);
        }
    }
    Ok((count, names))
}

fn check_output(path: &Path, job: &Job) -> Result<bool> {
    use std::io::BufRead;
    let mut found = vec![false; job.required_output.len()];
    let mut proofs = 0;
    let mut mutants = 0;
    for line in std::io::BufReader::new(File::open(path)?).lines() {
        let line = line?;
        for (index, marker) in job.required_output.iter().enumerate() {
            found[index] |= line.contains(marker);
        }
        if let Some(count) = line
            .trim()
            .strip_prefix("Complete - ")
            .and_then(|s| s.split_once(" successfully verified harnesses,"))
            .and_then(|(n, _)| n.parse::<usize>().ok())
        {
            proofs = proofs.max(count);
        }
        for prefix in ["Found ", "Iteration excludes "] {
            if let Some(count) = line
                .trim()
                .strip_prefix(prefix)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse::<usize>().ok())
            {
                mutants = mutants.max(count);
            }
        }
    }
    Ok(found.into_iter().all(|v| v) && proofs >= job.min_proofs && mutants >= job.min_mutants)
}

fn effective_command(job: &Job, key: &str) -> Result<Vec<String>> {
    let mut command = job.command.clone();
    for argument in &mut command {
        if argument == "@fuzz-project" {
            *argument = format!("target/core-sdk-fuzz-project-v2/{key}/fuzz");
        }
    }
    if job.id == "mutations" {
        let index = command
            .iter()
            .position(|arg| arg == "--output")
            .ok_or("mutation job requires an output directory")?
            + 1;
        if command.get(index).map(String::as_str) != Some("target/core-sdk-mutants") {
            return fail("unexpected mutation output directory");
        }
        let path = PathBuf::from("target/core-sdk-mutants").join(key);
        for part in [
            path.clone(),
            path.join("mutants.out"),
            path.join("mutants.out/caught.txt"),
            path.join("mutants.out/unviable.txt"),
            path.join("mutants.out/previously_caught.txt"),
            path.join("mutants.out.old"),
        ] {
            if fs::symlink_metadata(&part).is_ok_and(|m| m.file_type().is_symlink()) {
                return fail("refusing symlink in mutation checkpoint");
            }
        }
        command[index] = path.to_string_lossy().into_owned();
        // The output directory is keyed by the complete revision and command.
        command.push("--iterate".into());
    }
    Ok(command)
}

// Checkpoints outlive any one snapshot. The key binds them to the scoped
// inputs, command and toolchain, so unrelated snapshots can safely reuse them.
fn persistent_outputs(job: &Job, key: &str, dir: &Path, command: &mut [String]) -> Result<()> {
    let output = if job.id == "mutations" {
        Some((
            command
                .iter()
                .position(|arg| arg == "--output")
                .ok_or("missing mutation output")?
                + 1,
            "mutations",
        ))
    } else if job.id.starts_with("fuzz-") {
        let index = command
            .iter()
            .position(|arg| arg.starts_with("target/core-sdk-corpus/"))
            .ok_or("missing fuzz corpus")?;
        Some((index, "corpus"))
    } else {
        None
    };
    let Some((index, name)) = output else {
        return Ok(());
    };
    if key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return fail("invalid checkpoint key");
    }
    let root = dir.join("artifacts");
    let job_dir = root.join(key);
    let output_dir = job_dir.join(name);
    for path in [&root, &job_dir, &output_dir] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => return fail("invalid checkpoint directory"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(path)?,
            Err(error) => return Err(error.into()),
        }
    }
    if name == "mutations" {
        for path in [
            "mutants.out",
            "mutants.out/caught.txt",
            "mutants.out/unviable.txt",
            "mutants.out/previously_caught.txt",
            "mutants.out.old",
        ] {
            if fs::symlink_metadata(output_dir.join(path))
                .is_ok_and(|meta| meta.file_type().is_symlink())
            {
                return fail("refusing symlink in mutation checkpoint");
            }
        }
    }
    command[index] = output_dir.to_string_lossy().into_owned();
    Ok(())
}

// cargo-fuzz creates artifact directories inside its project. Give it a
// writable project shell whose source and dependencies point at the snapshot.
#[cfg(unix)]
fn fuzz_project(key: &str, create: bool) -> Result<()> {
    use std::os::unix::fs::symlink;
    let project = PathBuf::from("target/core-sdk-fuzz-project-v2").join(key);
    for path in [
        PathBuf::from("target"),
        PathBuf::from("target/core-sdk-fuzz-project-v2"),
        project.clone(),
        project.join("fuzz"),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => return fail("invalid fuzz project directory"),
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&path)?
            }
            Err(error) => return Err(error.into()),
        }
    }
    {
        let link = project.join("fuzz/fuzz_targets");
        let source = Path::new("fuzz/fuzz_targets").canonicalize()?;
        match fs::symlink_metadata(&link) {
            Ok(meta) if meta.file_type().is_symlink() && link.canonicalize()? == source => {}
            Ok(_) => return fail("invalid fuzz project source link"),
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                symlink(source, link)?
            }
            Err(error) => return Err(error.into()),
        }
    }
    for name in ["Cargo.toml", "Cargo.lock"] {
        let mut source = fs::read(Path::new("fuzz").join(name))?;
        if name == "Cargo.toml" {
            let mut manifest = String::from_utf8(source)?;
            // Cargo treats symlinked path dependencies as separate packages.
            // Resolve each path against the original workspace before copying.
            for package in ["domain", "policy", "persistence"] {
                let relative = format!("../crates/{package}");
                let original = format!("path = {relative:?}");
                if manifest.matches(&original).count() != 1 {
                    return fail("unexpected fuzz dependency path");
                }
                let absolute = Path::new("crates").join(package).canonicalize()?;
                let replacement = format!("path = {}", serde_json::to_string(&absolute)?);
                manifest = manifest.replace(&original, &replacement);
            }
            source = manifest.into_bytes();
        }
        let destination = project.join("fuzz").join(name);
        match fs::symlink_metadata(&destination) {
            Ok(meta) if meta.is_file() && fs::read(&destination)? == source => {}
            Ok(_) => return fail("fuzz project configuration changed"),
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(destination)?;
                std::io::Write::write_all(&mut file, &source)?;
                file.sync_all()?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn fuzz_project(_: &str, _: bool) -> Result<()> {
    fail("isolated fuzz projects require Unix links")
}

fn stop(child: &mut Child) -> Result<()> {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    child.wait()?;
    Ok(())
}

fn start(job: &Job, rev: &Revision, dir: &Path, cap: Resources) -> Result<Option<Active>> {
    let k = key(job, rev)?;
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    recover(&mut state);
    if state
        .records
        .get(&k)
        .is_some_and(|r| matches!(r.outcome, Outcome::Passed | Outcome::Running))
    {
        save(dir, &state)?;
        return Ok(None);
    }
    if state.records.values().any(|r| {
        r.outcome == Outcome::Running
            && (job.exclusive
                || r.exclusive
                || (job.id.starts_with("kani-") && r.job.starts_with("kani-"))
                || overlapping_tests(&command_args(job), &process_args(&r.command)))
    }) {
        return Ok(None);
    }
    let used = state
        .records
        .values()
        .filter(|r| r.outcome == Outcome::Running)
        .fold(Resources::ZERO, |used, record| used.add(record.into()));
    let mut available = cap;
    available.disk_mib = available.disk_mib.min(available_disk_mib(dir)?);
    if !Resources::from(job).fits(used, available) {
        return Ok(None);
    }
    prepare_directories(job)?;
    if job.command.iter().any(|arg| arg == "@fuzz-project") {
        fuzz_project(&k, true)?;
    }
    let mut command = effective_command(job, &k)?;
    persistent_outputs(job, &k, dir, &mut command)?;
    #[cfg(unix)]
    let mut scratch: Option<tempfile::TempDir> = None;
    #[cfg(not(unix))]
    let scratch: Option<tempfile::TempDir> = None;
    if job.id == "mutations" {
        #[cfg(unix)]
        {
            let scratch_dir = dir.join("scratch");
            fs::create_dir_all(&scratch_dir)?;
            let temp = tempfile::Builder::new()
                .prefix("mutations-")
                .tempdir_in(scratch_dir)?;
            let reg = registry()?;
            let expected = source_digest(Path::new("."), &reg.sources)?;
            crate::coordinator_snapshot::writable_copy(
                Path::new("."),
                &reg.sources,
                temp.path(),
                &expected,
                source_digest,
                false,
            )?;
            command.extend(["--dir".into(), temp.path().to_string_lossy().into_owned()]);
            let output = command
                .iter()
                .position(|arg| arg == "--output")
                .ok_or("missing mutation output")?
                + 1;
            command[output] = std::env::current_dir()?
                .join(&command[output])
                .to_string_lossy()
                .into_owned();
            scratch = Some(temp);
        }
        #[cfg(not(unix))]
        return fail("isolated mutation testing requires Unix");
    }
    let attempt = state
        .records
        .get(&k)
        .map_or(1, |r| r.attempt.saturating_add(1));
    let log_name = format!("{k}-{attempt}.log");
    let log = File::create(dir.join("logs").join(&log_name))?;
    let mut record = Record {
        job: job.id.clone(),
        command: command.clone(),
        revision: rev.clone(),
        outcome: Outcome::Running,
        owner_pid: Some(std::process::id()),
        child_pid: None,
        cpu: job.cpu,
        memory_mib: job.memory_mib,
        disk_mib: job.disk_mib,
        io_slots: job.io_slots,
        exclusive: job.exclusive,
        attempt,
        log: Some(log_name),
        detail: "running".into(),
    };
    state.records.insert(k.clone(), record.clone());
    save(dir, &state)?;
    let mut cmd = child_command(&command[0])?;
    cmd.args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .env("CARGO_BUILD_JOBS", job.cpu.to_string())
        .env("RUST_TEST_THREADS", job.cpu.to_string())
        .env("CARGO_TERM_COLOR", "never");
    // Mutation builds must never share artifacts with the snapshot or other
    // jobs. Cargo can otherwise reuse artifacts from a mutated source tree.
    if let Some(scratch) = &scratch {
        cmd.env("CARGO_TARGET_DIR", scratch.path().join("build-target"));
    } else if job.id.starts_with("fuzz-") {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target/core-sdk-builds"));
        cmd.env("CARGO_TARGET_DIR", target.join("fuzz").join(&k));
    }
    if job.exclusive {
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("VELIQO_BENCH_") {
                cmd.env_remove(name);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            record.child_pid = Some(child.id());
            state.records.insert(k.clone(), record);
            if let Err(e) = save(dir, &state) {
                stop(&mut child)?;
                return Err(e);
            }
            println!("started {}", job.id);
            Ok(Some(Active {
                child,
                _scratch: scratch,
                key: k,
                job: job.id.clone(),
                revision: rev.clone(),
                started: Instant::now(),
                timeout: Duration::from_secs(job.timeout_seconds),
                benchmark_load_limit: job.exclusive.then(benchmark_load_limit),
            }))
        }
        Err(e) => {
            record.outcome = Outcome::Blocked;
            record.owner_pid = None;
            record.detail = format!("cannot start command: {e}");
            state.records.insert(k, record);
            save(dir, &state)?;
            Ok(None)
        }
    }
}

fn finish(active: &mut Active, dir: &Path, reg: &Registry, forced: bool) -> Result<()> {
    let code = if forced {
        stop(&mut active.child)?;
        None
    } else {
        Some(active.child.wait()?.success())
    };
    let job = reg
        .jobs
        .iter()
        .find(|j| j.id == active.job)
        .ok_or("running job missing from registry")?;
    let unchanged = revision(reg)
        .and_then(|full| job_revision(reg, job, &full))
        .is_ok_and(|r| r == active.revision)
        && (!job.command.iter().any(|arg| arg == "@fuzz-project")
            || fuzz_project(&active.key, false).is_ok());
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    let record = state
        .records
        .get_mut(&active.key)
        .ok_or("running checkpoint disappeared")?;
    let tests = if code == Some(true) && (job.min_tests > 0 || !job.required_tests.is_empty()) {
        record
            .log
            .as_ref()
            .and_then(|log| passed_tests(&dir.join("logs").join(log)).ok())
    } else {
        None
    };
    let insufficient_tests = code == Some(true)
        && (job.min_tests > 0 || !job.required_tests.is_empty())
        && tests.as_ref().is_none_or(|(count, names)| {
            *count < job.min_tests || job.required_tests.iter().any(|name| !names.contains(name))
        });
    let insufficient_output = code == Some(true)
        && (job.min_proofs > 0 || job.min_mutants > 0 || !job.required_output.is_empty())
        && !record
            .log
            .as_ref()
            .is_some_and(|log| check_output(&dir.join("logs").join(log), job).unwrap_or(false));
    let contaminated = active
        .benchmark_load_limit
        .is_some_and(|limit| load_average().map_or(true, |load| load > limit));
    record.outcome = if !unchanged {
        Outcome::Stale
    } else if contaminated {
        Outcome::Blocked
    } else if insufficient_tests || insufficient_output {
        Outcome::Failed
    } else {
        match code {
            Some(true) => Outcome::Passed,
            Some(false) => Outcome::Failed,
            None => Outcome::Interrupted,
        }
    };
    record.detail = if !unchanged {
        "source changed during execution"
    } else if contaminated {
        "benchmark host load exceeded the controlled limit; rerun when idle"
    } else if forced {
        "cancelled or time limit reached; rerun required"
    } else if insufficient_tests || insufficient_output {
        "required test or proof output missing; inspect log"
    } else if code == Some(true) {
        "command exited successfully"
    } else {
        "command failed; inspect log"
    }
    .into();
    record.owner_pid = None;
    record.child_pid = None;
    println!("finished {}: {:?}", active.job, record.outcome);
    save(dir, &state)
}

fn blocked(job: &Job, rev: &Revision, dir: &Path, detail: String) -> Result<()> {
    let k = key(job, rev)?;
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    let recovered = recover(&mut state);
    if state.records.get(&k).is_some_and(|r| {
        matches!(r.outcome, Outcome::Passed | Outcome::Running)
            || (r.outcome == Outcome::Blocked && r.detail == detail)
    }) {
        if recovered {
            save(dir, &state)?;
        }
        return Ok(());
    }
    let attempt = state
        .records
        .get(&k)
        .map_or(1, |r| r.attempt.saturating_add(1));
    state.records.insert(
        k,
        Record {
            job: job.id.clone(),
            command: job.command.clone(),
            revision: rev.clone(),
            outcome: Outcome::Blocked,
            owner_pid: None,
            child_pid: None,
            cpu: job.cpu,
            memory_mib: job.memory_mib,
            disk_mib: job.disk_mib,
            io_slots: job.io_slots,
            exclusive: job.exclusive,
            attempt,
            log: None,
            detail: detail.clone(),
        },
    );
    println!("blocked {}: {detail}", job.id);
    save(dir, &state)
}

fn outcome(dir: &Path, job: &Job, rev: &Revision) -> Result<Option<Outcome>> {
    let _lock = Lock::acquire(dir)?;
    let mut state = load(dir)?;
    if recover(&mut state) {
        save(dir, &state)?;
    }
    Ok(state
        .records
        .get(&key(job, rev)?)
        .map(|r| r.outcome.clone()))
}

fn execute(reg: &Registry, dir: &Path, names: &[String], args: &[String]) -> Result<()> {
    install_cancellation()?;
    let shared_digest = source_digest(Path::new("."), &reg.shared_sources)?;
    let registry_digest = source_digest(Path::new("."), &[REGISTRY.to_owned()])?;
    let mut rev = revision(reg)?;
    let cap = limits(args)?;
    let budget = option(args, "--budget-seconds")
        .map(str::parse::<u64>)
        .transpose()?;
    let wait_external = args.iter().any(|arg| arg == "--wait-external");
    if budget == Some(0) {
        return fail("execution budget must be positive");
    }
    let started = Instant::now();
    let mut pending: Vec<&Job> = reg
        .jobs
        .iter()
        .filter(|j| names.is_empty() || names.contains(&j.id))
        .collect();
    pending.sort_by_key(|job| (job.priority, &job.id));
    if !names.is_empty() && names.iter().any(|id| !reg.jobs.iter().any(|j| &j.id == id)) {
        return fail("unknown verification job");
    }
    let selected: Vec<&Job> = pending.clone();
    let mut job_revs = selected
        .iter()
        .map(|job| Ok((job.id.clone(), job_revision(reg, job, &rev)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut active: Vec<Active> = Vec::new();
    let mut external_retry: BTreeMap<String, Instant> = BTreeMap::new();
    let mut interrupted = false;
    let mut last_revision_check = Instant::now();
    // The parent verifies this sealed snapshot before and after execution.
    // Rehashing the entire tree while a benchmark runs adds I/O and CPU load.
    let immutable_source = std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT").is_some();
    println!("resource limits: {cap:?}");
    let benchmark_max_load = benchmark_load_limit();
    while !pending.is_empty() || !active.is_empty() {
        if CANCELLED.load(Ordering::Relaxed)
            || budget.is_some_and(|s| started.elapsed() >= Duration::from_secs(s))
        {
            for mut job in active.drain(..) {
                finish(&mut job, dir, reg, true)?;
            }
            interrupted = true;
            break;
        }
        let mut i = 0;
        while i < active.len() {
            let done = active[i].child.try_wait()?.is_some();
            let timeout = active[i].started.elapsed() >= active[i].timeout;
            if done || timeout {
                let mut job = active.swap_remove(i);
                finish(&mut job, dir, reg, !done && timeout)?;
            } else {
                i += 1;
            }
        }
        // Keep independent checks running when only their unrelated inputs change.
        if !immutable_source
            && (active.is_empty() || last_revision_check.elapsed() >= Duration::from_secs(5))
        {
            let current = revision(reg)?;
            if current != rev {
                if current.head != rev.head
                    || current.toolchain != rev.toolchain
                    || current.host != rev.host
                    || source_digest(Path::new("."), &reg.shared_sources)? != shared_digest
                    || source_digest(Path::new("."), &[REGISTRY.to_owned()])? != registry_digest
                {
                    for mut job in active.drain(..) {
                        finish(&mut job, dir, reg, true)?;
                    }
                    return fail(
                        "shared inputs changed during scheduling; resume with the new registry",
                    );
                }
                let refreshed = selected
                    .iter()
                    .map(|job| Ok((job.id.clone(), job_revision(reg, job, &current)?)))
                    .collect::<Result<BTreeMap<_, _>>>()?;
                // A changing checkout cannot provide a consistent set of fingerprints.
                if revision(reg)? != current {
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                let mut i = 0;
                while i < active.len() {
                    if active[i].revision != refreshed[&active[i].job] {
                        let mut job = active.swap_remove(i);
                        finish(&mut job, dir, reg, true)?;
                    } else {
                        i += 1;
                    }
                }
                pending = selected
                    .iter()
                    .copied()
                    .filter(|job| !active.iter().any(|a| a.job == job.id))
                    .collect();
                job_revs = refreshed;
                rev = current;
                println!("source changed; refreshed affected checks");
            }
        }
        if last_revision_check.elapsed() >= Duration::from_secs(5) {
            last_revision_check = Instant::now();
        }
        let mut next = Vec::new();
        let mut waiting_external = false;
        for job in pending {
            let job_rev = &job_revs[&job.id];
            match outcome(dir, job, job_rev)? {
                Some(Outcome::Passed) => {
                    println!("reused {}", job.id);
                    continue;
                }
                Some(Outcome::Running) => {
                    if wait_external {
                        waiting_external = true;
                        next.push(job);
                    } else {
                        println!("already running {}", job.id);
                    }
                    continue;
                }
                _ => {}
            }
            if !Resources::from(job).fits(Resources::ZERO, cap) {
                blocked(
                    job,
                    job_rev,
                    dir,
                    "job exceeds configured resource limits".into(),
                )?;
                continue;
            }
            // Avoid probing while other jobs hold all the configured capacity.
            let used = active.iter().fold(Resources::ZERO, |used, active| {
                reg.jobs
                    .iter()
                    .find(|j| j.id == active.job)
                    .map_or(used, |job| used.add(job.into()))
            });
            if !Resources::from(job).fits(used, cap) {
                next.push(job);
                continue;
            }
            if active.iter().any(|a| {
                reg.jobs.iter().find(|j| j.id == a.job).is_some_and(|j| {
                    tools_conflict(job, j)
                        || overlapping_tests(&command_args(job), &command_args(j))
                })
            }) {
                next.push(job);
                continue;
            }
            if wait_external
                && external_retry
                    .get(&job.id)
                    .is_some_and(|t| *t > Instant::now())
            {
                waiting_external = true;
                next.push(job);
                continue;
            }
            if job.exclusive {
                let load = load_average()?;
                if load > benchmark_max_load {
                    blocked(
                        job,
                        job_rev,
                        dir,
                        format!(
                            "host load {load:.2} exceeds benchmark limit {benchmark_max_load:.2}"
                        ),
                    )?;
                    if wait_external {
                        external_retry
                            .insert(job.id.clone(), Instant::now() + Duration::from_secs(5));
                        waiting_external = true;
                        next.push(job);
                    }
                    continue;
                }
                println!("exclusive {} starting at host load {load:.2}", job.id);
            }
            if let Some(pid) = external_running(job, dir)? {
                blocked(
                    job,
                    job_rev,
                    dir,
                    format!("matching external process {pid} is running; retry after it exits"),
                )?;
                if wait_external {
                    external_retry.insert(job.id.clone(), Instant::now() + Duration::from_secs(5));
                    waiting_external = true;
                    next.push(job);
                }
                continue;
            }
            external_retry.remove(&job.id);
            if let Some(reason) = probe(job)? {
                blocked(job, job_rev, dir, reason)?;
                continue;
            }
            if let Some(job_active) = start(job, job_rev, dir, cap)? {
                active.push(job_active);
            } else {
                match outcome(dir, job, job_rev)? {
                    Some(Outcome::Running | Outcome::Blocked) if wait_external => {
                        waiting_external = true;
                        next.push(job);
                    }
                    Some(Outcome::Passed | Outcome::Running | Outcome::Blocked) => {}
                    _ => {
                        waiting_external |= wait_external;
                        next.push(job);
                    }
                }
            }
        }
        pending = next;
        if active.is_empty() && !pending.is_empty() {
            if waiting_external {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            // Another coordinator holds the remaining capacity. A later run resumes.
            println!("waiting for resources held by another coordinator");
            interrupted = true;
            break;
        }
        if !active.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let mut all_passed = !interrupted && revision(reg)? == rev;
    for job in selected {
        let result = outcome(dir, job, &job_revs[&job.id])?;
        println!("{}: {:?}", job.id, result);
        all_passed &= result == Some(Outcome::Passed);
    }
    if !all_passed {
        return fail("verification incomplete; inspect status and resume");
    }
    Ok(())
}

fn add_worktree(name: &str) -> Result<()> {
    if !identifier(name) {
        return fail("worktree name must be an identifier");
    }
    let home = std::env::var_os("HOME").ok_or("home directory unavailable")?;
    let parent = PathBuf::from(home).join(".codex/worktrees").join(name);
    let path = parent.join("veliqo");
    if path.try_exists()? {
        return fail("worktree path already exists");
    }
    fs::create_dir_all(&parent)?;
    let status = Command::new("git")
        .args(["worktree", "add", "--detach"])
        .arg(&path)
        .arg("HEAD")
        .status()?;
    if !status.success() {
        return fail("git worktree add failed");
    }
    println!(
        "created {} at HEAD; uncommitted changes are not included",
        path.display()
    );
    Ok(())
}

fn integrate(dir: &Path, task: &str, commit: &str, reg: &Registry) -> Result<()> {
    if !identifier(task)
        || !matches!(commit.len(), 40 | 64)
        || !commit.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return fail("integrate requires a task and full commit hash");
    }
    let _lock = Lock::acquire(dir)?;
    let state = load(dir)?;
    let shared_before = source_digest(Path::new("."), &reg.shared_sources)?;
    if !text(
        "git",
        &["status", "--porcelain", "--untracked-files=normal"],
    )?
    .trim()
    .is_empty()
    {
        return fail("integration checkout must be clean; preserve existing changes");
    }
    let resolved = text(
        "git",
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )?;
    if resolved.trim() != commit.to_ascii_lowercase() {
        return fail("commit did not resolve exactly");
    }
    let changed = output(
        "git",
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            &format!("HEAD...{commit}"),
        ],
    )?;
    for bytes in changed.stdout.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        let path = std::str::from_utf8(bytes)?;
        if !owned_scope(path)
            || !state.claims.iter().any(|(p, owner)| {
                owner == task && (path == p || path.starts_with(&format!("{p}/")))
            })
        {
            return fail(format!(
                "integration requires an exclusive claim for {path}"
            ));
        }
    }
    let status = Command::new("git")
        .args(["merge", "--no-ff", "--no-commit", commit])
        .status()?;
    if !status.success() {
        return fail(
            "merge failed; inspect the checkout and resolve conflicts before verification",
        );
    }
    drop(_lock);
    if source_digest(Path::new("."), &reg.shared_sources)? != shared_before {
        return fail(
            "merge staged; shared configuration changed, rebuild and run coordinator checks on the merged checkout",
        );
    }
    let merged_registry = registry()?;
    // Leave the merge staged for review; no commit is created.
    execute(
        &merged_registry,
        dir,
        &[
            "core-tests".into(),
            "sdk-tests".into(),
            "cli-tests".into(),
            "safety-tests".into(),
            "journal".into(),
        ],
        &[],
    )
}

pub fn run(args: &[String]) -> Result<()> {
    let reg = registry()?;
    let dir = state_dir()?;
    let (command, rest) = args.split_first().ok_or(
        "coordinator requires status, run, attest, claim, release, worktree-add or integrate",
    )?;
    match command.as_str() {
        "status" if rest.is_empty() => status(&reg, &dir),
        "run" => {
            let mut names = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if matches!(
                    rest[i].as_str(),
                    "--cpu" | "--memory-mib" | "--disk-mib" | "--io-slots" | "--budget-seconds"
                ) {
                    if i + 1 >= rest.len() {
                        return fail("resource option requires a value");
                    }
                    i += 2;
                } else if rest[i] == "--wait-external" {
                    i += 1;
                } else if rest[i].starts_with('-') {
                    return fail(format!("unknown option {}", rest[i]));
                } else {
                    names.push(rest[i].clone());
                    i += 1;
                }
            }
            if names == ["all"] {
                names.clear();
            }
            execute(&reg, &dir, &names, rest)
        }
        "claim" => claim(&dir, rest, false),
        "release" => claim(&dir, rest, true),
        "attest" => attest(&reg, &dir, rest),
        "snapshot" if rest.is_empty() => {
            let snapshot = create_snapshot(&reg, &dir)?;
            println!("verification snapshot {}", snapshot.workspace.display());
            Ok(())
        }
        "snapshot-run" => snapshot_run(&reg, &dir, rest),
        "mission" if rest == ["status"] => mission_status(&reg, &dir),
        "mission" if rest.len() == 2 && rest[0] == "checkout" => {
            mission_checkout(&reg, &dir, &rest[1])
        }
        "mission" if rest.len() == 3 && rest[0] == "integrate" => {
            mission_integrate(&reg, &dir, &rest[1], &rest[2])
        }
        "mission" if rest.first().is_some_and(|arg| arg == "run") => mission_run(&dir, &rest[1..]),
        "recover-integrations" if rest.is_empty() => {
            crate::coordinator_integration::recover(Path::new("."))
        }
        "worktree-add" if rest.len() == 1 => add_worktree(&rest[0]),
        "integrate" if rest.len() == 2 => integrate(&dir, &rest[0], &rest[1], &reg),
        _ => fail("invalid coordinator command or arguments"),
    }
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
