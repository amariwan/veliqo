//! Dependency-aware Core and SDK mission planning and local adapter execution.
//! Adapter exit status never constitutes acceptance evidence.

#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

use crate::{Result, util::fail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MISSION_FILE: &str = "verification/core-sdk-missions.toml";
const CORE_FILE: &str = "verification/core-sdk.toml";
const MAX_ATTEMPTS_PER_APPROACH: usize = 2;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Objective {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Priority {
    Critical,
    High,
    Normal,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Task {
    pub id: String,
    pub requirements: Vec<String>,
    pub owned_paths: Vec<String>,
    pub approaches: Vec<String>,
    pub objectives: Vec<String>,
    pub depends_on: Vec<String>,
    pub priority: Priority,
    pub instructions: String,
    pub external: Option<String>,
}

#[derive(Deserialize)]
struct MissionRegistry {
    schema: u32,
    objectives: Vec<Objective>,
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
struct CoreRegistry {
    requirements: Vec<Requirement>,
    jobs: Vec<CoreJob>,
}

#[derive(Deserialize)]
struct Requirement {
    id: String,
    jobs: Vec<String>,
}

#[derive(Deserialize)]
struct CoreJob {
    id: String,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TaskStatus {
    Ready,
    NeedsVerification,
    Waiting,
    Complete,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PlannedTask {
    pub task: Task,
    pub status: TaskStatus,
    pub missing_jobs: Vec<String>,
    pub missing_requirements: Vec<String>,
    pub waiting_on: Vec<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn unique_ids<'a>(ids: impl Iterator<Item = &'a str>, label: &str) -> Result<BTreeSet<String>> {
    let mut result = BTreeSet::new();
    for id in ids {
        if !valid_id(id) || !result.insert(id.to_owned()) {
            return fail(format!("invalid or duplicate {label} ID {id}"));
        }
    }
    Ok(result)
}

fn validate(reg: &MissionRegistry, core: &CoreRegistry) -> Result<()> {
    if reg.schema != 1 {
        return fail("unsupported Core and SDK mission schema");
    }
    let objectives = unique_ids(reg.objectives.iter().map(|o| o.id.as_str()), "objective")?;
    let expected: BTreeSet<_> = (1..=10).map(|n| format!("VCE-{n:02}")).collect();
    if objectives != expected || reg.objectives.iter().any(|o| o.name.trim().is_empty()) {
        return fail("mission registry must cover VCE-01 through VCE-10");
    }
    let tasks = unique_ids(reg.tasks.iter().map(|t| t.id.as_str()), "task")?;
    let requirements = unique_ids(
        core.requirements.iter().map(|r| r.id.as_str()),
        "requirement",
    )?;
    let jobs = unique_ids(core.jobs.iter().map(|j| j.id.as_str()), "job")?;
    for req in &core.requirements {
        if req.jobs.is_empty() || req.jobs.iter().any(|j| !jobs.contains(j)) {
            return fail(format!("invalid verification jobs for {}", req.id));
        }
    }
    let mut covered_req = BTreeSet::new();
    let mut covered_obj = BTreeSet::new();
    let by_id: BTreeMap<_, _> = reg.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    for task in &reg.tasks {
        if task.requirements.is_empty()
            || task.objectives.is_empty()
            || task.instructions.trim().is_empty()
            || task.owned_paths.is_empty()
            || task.owned_paths.iter().any(|p| !valid_scope(p))
            || task.approaches.len() < 2
            || task.approaches.iter().any(|a| a.trim().len() < 8)
            || task.approaches.iter().collect::<BTreeSet<_>>().len() != task.approaches.len()
            || task.requirements.iter().any(|r| !requirements.contains(r))
            || task.objectives.iter().any(|o| !objectives.contains(o))
            || task.depends_on.iter().any(|d| !tasks.contains(d))
        {
            return fail(format!("invalid mapping for task {}", task.id));
        }
        for r in &task.requirements {
            if !covered_req.insert(r.clone()) {
                return fail(format!("requirement {r} assigned more than once"));
            }
        }
        covered_obj.extend(task.objectives.iter().cloned());
    }
    if covered_req != requirements || covered_obj != objectives {
        return fail("mission registry does not cover every requirement and objective");
    }
    fn visit<'a>(
        id: &'a str,
        by_id: &BTreeMap<&'a str, &'a Task>,
        visiting: &mut BTreeSet<&'a str>,
        visited: &mut BTreeSet<&'a str>,
    ) -> Result<()> {
        if visited.contains(id) {
            return Ok(());
        }
        if !visiting.insert(id) {
            return fail(format!("cyclic mission dependency at {id}"));
        }
        for dependency in &by_id[id].depends_on {
            visit(dependency, by_id, visiting, visited)?;
        }
        visiting.remove(id);
        visited.insert(id);
        Ok(())
    }
    let mut visited = BTreeSet::new();
    for id in by_id.keys() {
        visit(id, &by_id, &mut BTreeSet::new(), &mut visited)?;
    }
    Ok(())
}

pub(crate) fn plan(
    passed_jobs: &BTreeSet<String>,
    completed_requirements: &BTreeSet<String>,
) -> Result<Vec<PlannedTask>> {
    plan_at(&crate::util::root(), passed_jobs, completed_requirements)
}

fn plan_at(
    root: &Path,
    passed_jobs: &BTreeSet<String>,
    completed_requirements: &BTreeSet<String>,
) -> Result<Vec<PlannedTask>> {
    let reg: MissionRegistry = toml::from_str(&std::fs::read_to_string(root.join(MISSION_FILE))?)?;
    let core: CoreRegistry = toml::from_str(&std::fs::read_to_string(root.join(CORE_FILE))?)?;
    validate(&reg, &core)?;
    let reqs: BTreeMap<_, _> = core
        .requirements
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect();
    let jobs: BTreeSet<_> = core.jobs.iter().map(|j| j.id.as_str()).collect();
    if completed_requirements
        .iter()
        .any(|r| !reqs.contains_key(r.as_str()))
        || passed_jobs.iter().any(|j| !jobs.contains(j.as_str()))
    {
        return fail("unknown requirement or verification job in mission evidence");
    }
    for requirement in completed_requirements {
        if reqs[requirement.as_str()]
            .jobs
            .iter()
            .any(|job| !passed_jobs.contains(job))
        {
            return fail(format!(
                "completed requirement {requirement} lacks passing verification"
            ));
        }
    }
    let complete_tasks: BTreeSet<_> = reg
        .tasks
        .iter()
        .filter(|t| {
            t.requirements
                .iter()
                .all(|r| completed_requirements.contains(r))
        })
        .map(|t| t.id.clone())
        .collect();
    let mut result = Vec::new();
    for task in reg.tasks {
        let missing_requirements: Vec<_> = task
            .requirements
            .iter()
            .filter(|r| !completed_requirements.contains(*r))
            .cloned()
            .collect();
        let missing_jobs: BTreeSet<_> = missing_requirements
            .iter()
            .flat_map(|r| reqs[r.as_str()].jobs.iter())
            .filter(|j| !passed_jobs.contains(*j))
            .cloned()
            .collect();
        let waiting_on: Vec<_> = task
            .depends_on
            .iter()
            .filter(|d| !complete_tasks.contains(*d))
            .cloned()
            .collect();
        let status = if missing_requirements.is_empty() {
            TaskStatus::Complete
        } else if !waiting_on.is_empty() {
            TaskStatus::Waiting
        } else if missing_jobs.is_empty() {
            // Human-reviewed acceptance may still be outstanding.
            TaskStatus::NeedsVerification
        } else {
            TaskStatus::Ready
        };
        result.push(PlannedTask {
            task,
            status,
            missing_jobs: missing_jobs.into_iter().collect(),
            missing_requirements,
            waiting_on,
        });
    }
    result.sort_by(|a, b| {
        (a.status, a.task.priority, &a.task.id).cmp(&(b.status, b.task.priority, &b.task.id))
    });
    Ok(result)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum AttemptStatus {
    Running,
    Interrupted,
    Failed,
    TimedOut,
    Proposed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Attempt {
    pub number: usize,
    pub approach: String,
    pub source_sha256: String,
    pub worktree: PathBuf,
    pub owned_paths: Vec<String>,
    pub started_unix: u64,
    pub finished_unix: Option<u64>,
    pub pid: Option<u32>,
    pub status: AttemptStatus,
    pub exit_code: Option<i32>,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn save_attempts(path: &Path, attempts: &[Attempt]) -> Result<()> {
    let parent = path.parent().ok_or("missing checkpoint directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut tmp, attempts)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn valid_scope(path: &str) -> bool {
    let roots = [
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
        "docs/mission/core-sdk.md",
    ];
    !path.is_empty()
        && path.is_ascii()
        && !path.contains(['\\', ':'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && roots
            .iter()
            .any(|root| path == *root || path.starts_with(&format!("{root}/")))
}

fn retry_allowed(attempts: &[Attempt], approach: &str) -> bool {
    attempts.iter().filter(|a| a.approach == approach).count() < MAX_ATTEMPTS_PER_APPROACH
}

/// Choose an untried approach after a proposal or failure. Interrupted attempts
/// resume their original approach while its retry budget remains available.
pub(crate) fn next_approach(task: &PlannedTask, state_dir: &Path) -> Result<Option<String>> {
    if !valid_id(&task.task.id) {
        return fail("invalid mission ID");
    }
    if !matches!(
        task.status,
        TaskStatus::Ready | TaskStatus::NeedsVerification
    ) {
        return Ok(None);
    }
    let checkpoint = state_dir
        .join("missions")
        .join(&task.task.id)
        .join("attempts.json");
    let attempts: Vec<Attempt> = if checkpoint.exists() {
        serde_json::from_slice(&std::fs::read(checkpoint)?)?
    } else {
        Vec::new()
    };
    if let Some(last) = attempts.last()
        && matches!(
            last.status,
            AttemptStatus::Running | AttemptStatus::Interrupted
        )
        && task.task.approaches.contains(&last.approach)
        && retry_allowed(&attempts, &last.approach)
    {
        return Ok(Some(last.approach.clone()));
    }
    Ok(task
        .task
        .approaches
        .iter()
        .find(|approach| !attempts.iter().any(|a| &a.approach == *approach))
        .cloned())
}

/// Hold this guard throughout integration so an adapter cannot still be writing.
#[cfg(unix)]
pub(crate) fn execution_guard(state_dir: &Path, task: &str) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    if !valid_id(task) {
        return fail("invalid mission task");
    }
    let dir = state_dir.join("missions").join(task);
    std::fs::create_dir_all(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("execution.lock"))?;
    // Another thread's fork can inherit this descriptor and keep the lock
    // held until its child execs or exits (FD_CLOEXEC only closes on exec).
    // Contention must persist before it means an adapter is still running.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(lock);
        }
        if !matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EWOULDBLOCK) | Some(libc::EINTR)
        ) || Instant::now() >= deadline
        {
            return fail("mission execution or integration is still active");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(unix))]
pub(crate) fn execution_guard(_state_dir: &Path, _task: &str) -> Result<std::fs::File> {
    fail("mission execution requires Unix locking support")
}

/// Run an explicitly configured local adapter in an existing linked worktree.
/// The caller must own the supplied paths through the coordinator's claims.
/// The adapter receives the task and checkpoint history as JSON on stdin.
/// Its successful exit creates a proposal that still requires independent checks.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute(
    task: &PlannedTask,
    worktree: &Path,
    state_dir: &Path,
    adapter: &Path,
    approach: &str,
    source_sha256: &str,
    owned_paths: &[String],
    timeout: u64,
) -> Result<Attempt> {
    execute_in(
        task,
        worktree,
        state_dir,
        adapter,
        approach,
        source_sha256,
        owned_paths,
        timeout,
        &crate::util::root(),
    )
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn execute_in(
    task: &PlannedTask,
    worktree: &Path,
    state_dir: &Path,
    adapter: &Path,
    approach: &str,
    source_sha256: &str,
    owned_paths: &[String],
    timeout: u64,
    root: &Path,
) -> Result<Attempt> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    if !matches!(
        task.status,
        TaskStatus::Ready | TaskStatus::NeedsVerification
    ) || !valid_id(&task.task.id)
        || approach.trim().len() < 8
        || source_sha256.len() != 64
        || !source_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || owned_paths.is_empty()
        || owned_paths.iter().any(|p| !valid_scope(p))
        || owned_paths != task.task.owned_paths
        || timeout == 0
    {
        return fail("invalid mission execution or missing ownership");
    }
    let worktree = worktree.canonicalize()?;
    if worktree == root.canonicalize()? || !worktree.join(".git").is_file() {
        return fail("mission execution requires a separate linked worktree");
    }
    let git_root = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&worktree)
        .output()?;
    if !git_root.status.success()
        || Path::new(String::from_utf8_lossy(&git_root.stdout).trim()).canonicalize()? != worktree
    {
        return fail("mission worktree is not a Git checkout root");
    }
    fn git_path(base: &Path, flag: &str) -> Result<PathBuf> {
        let output = Command::new("git")
            .args(["rev-parse", flag])
            .current_dir(base)
            .output()?;
        if !output.status.success() {
            return fail("cannot identify mission Git checkout");
        }
        let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        Ok(base.join(path).canonicalize()?)
    }
    let common = git_path(&worktree, "--git-common-dir")?;
    if git_path(&worktree, "--git-dir")? == common || common != git_path(root, "--git-common-dir")?
    {
        return fail("mission worktree must be linked to the active repository");
    }
    // Codex supports a documented noninteractive stdin interface. Other adapters
    // use the same JSON request protocol as an executable with no arguments.
    let codex = adapter.file_name().is_some_and(|name| name == "codex");
    let adapter = adapter.canonicalize()?;
    let dir = state_dir.join("missions").join(&task.task.id);
    std::fs::create_dir_all(&dir)?;
    // The inherited descriptor keeps the lock held while an orphaned adapter runs.
    let lock = execution_guard(state_dir, &task.task.id)?;
    let checkpoint = dir.join("attempts.json");
    let mut attempts: Vec<Attempt> = if checkpoint.exists() {
        serde_json::from_slice(&std::fs::read(&checkpoint)?)?
    } else {
        Vec::new()
    };
    for attempt in &mut attempts {
        if attempt.status == AttemptStatus::Running {
            if let Some(pid) = attempt.pid {
                let process = i32::try_from(pid).map_err(|_| "invalid checkpoint process ID")?;
                if process <= 1 {
                    return fail("invalid checkpoint process ID");
                }
                let alive = unsafe { libc::kill(process, 0) } == 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
                if alive {
                    return fail(format!(
                        "previous mission process {pid} is still running; inspect it before resuming"
                    ));
                }
            }
            attempt.status = AttemptStatus::Interrupted;
            attempt.finished_unix = Some(now()?);
        }
    }
    save_attempts(&checkpoint, &attempts)?;
    if !retry_allowed(&attempts, approach) {
        return fail("attempt limit reached; record a changed approach before retrying");
    }
    let number = attempts.len() + 1;
    let request = serde_json::json!({
        "schema": 1, "task": task, "approach": approach, "source_sha256": source_sha256,
        "worktree": worktree, "owned_paths": owned_paths, "previous_attempts": attempts,
        "checkpoint_directory": dir,
        "execution_rules": [
            "Work only on the listed owned_paths in this worktree.",
            "Implement the requested fixes and run focused tests with disposable data.",
            "Preserve existing changes, version 0.0.1 and sealed release candidates.",
            "Do not commit, push, tag or publish.",
            "Report remaining blockers and verification results. Acceptance is checked independently."
        ]
    });
    let request_path = dir.join(format!("attempt-{number:04}.json"));
    std::fs::write(&request_path, serde_json::to_vec_pretty(&request)?)?;
    let stdout_path = dir.join(format!("attempt-{number:04}.stdout"));
    let stderr_path = dir.join(format!("attempt-{number:04}.stderr"));
    let mut command = Command::new(adapter);
    if codex {
        command.args(["exec", "--sandbox", "workspace-write", "-"]);
    }
    command
        .current_dir(&worktree)
        .stdin(Stdio::from(std::fs::File::open(&request_path)?))
        .stdout(Stdio::from(std::fs::File::create(&stdout_path)?))
        .stderr(Stdio::from(std::fs::File::create(&stderr_path)?))
        .env("VELIQO_MISSION_ID", &task.task.id);
    let fd = lock.as_raw_fd();
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 || libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    attempts.push(Attempt {
        number,
        approach: approach.to_owned(),
        source_sha256: source_sha256.to_owned(),
        worktree,
        owned_paths: owned_paths.to_vec(),
        started_unix: now()?,
        finished_unix: None,
        pid: None,
        status: AttemptStatus::Running,
        exit_code: None,
    });
    save_attempts(&checkpoint, &attempts)?;
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let attempt = attempts.last_mut().expect("attempt exists");
            attempt.status = AttemptStatus::Failed;
            attempt.finished_unix = Some(now()?);
            save_attempts(&checkpoint, &attempts)?;
            return Err(error.into());
        }
    };
    attempts.last_mut().expect("attempt exists").pid = Some(child.id());
    if let Err(error) = save_attempts(&checkpoint, &attempts) {
        // Keep the process from continuing without a durable checkpoint.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
        return Err(error);
    }
    let started = Instant::now();
    let (status, exit_code) = loop {
        if let Some(exit) = child.try_wait()? {
            break (
                if exit.success() {
                    AttemptStatus::Proposed
                } else {
                    AttemptStatus::Failed
                },
                exit.code(),
            );
        }
        let output_size = std::fs::metadata(&stdout_path)?
            .len()
            .saturating_add(std::fs::metadata(&stderr_path)?.len());
        if crate::coordinator::cancelled() {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            break (AttemptStatus::Interrupted, None);
        }
        if started.elapsed() >= Duration::from_secs(timeout) || output_size > 64 * 1024 * 1024 {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            break (AttemptStatus::TimedOut, None);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // A successful parent can leave descendants writing to the checkout.
    // Reject that proposal and stop its process group before integration.
    let group_alive = unsafe { libc::kill(-(child.id() as i32), 0) } == 0;
    if group_alive {
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
    drop(lock);
    let quiescent = execution_guard(state_dir, &task.task.id);
    let status = if group_alive || quiescent.is_err() {
        AttemptStatus::Failed
    } else {
        status
    };
    let attempt = attempts.last_mut().expect("attempt exists");
    attempt.status = status;
    attempt.exit_code = exit_code;
    attempt.finished_unix = Some(now()?);
    let result = attempt.clone();
    save_attempts(&checkpoint, &attempts)?;
    Ok(result)
}

#[cfg(not(unix))]
#[cfg_attr(not(unix), allow(clippy::too_many_arguments))]
pub(crate) fn execute(
    _task: &PlannedTask,
    _worktree: &Path,
    _state_dir: &Path,
    _adapter: &Path,
    _approach: &str,
    _source_sha256: &str,
    _owned_paths: &[String],
    _timeout: u64,
) -> Result<Attempt> {
    fail("local mission execution requires Unix process-group and locking support")
}

#[cfg(test)]
#[path = "coordinator_missions_tests.rs"]
mod tests;
