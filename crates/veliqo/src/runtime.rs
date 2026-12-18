//! Optional background scheduler. Files are always changed by the normal optimizer.
use crate::domain::filesystem::{FileId, FilesystemBackend as _};
use crate::{
    CancellationToken, OptimizeConfig, Optimizer, Profile,
    persistence::runtime::{self, JobState, ProcessLock, Queue},
};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Fail-closed crash-recovery gate for autonomous execution: while the
/// journal reports an interrupted operation (started, never settled)
/// or cannot be read, the runtime must not start new mutations. A
/// human resolves the findings first (`veliqo --recover`, optionally
/// `--recover --apply`). Unreadable records also require manual review.
fn recovery_gate(journal: &impl crate::persistence::RunJournal) -> io::Result<()> {
    let recovery = crate::persistence::Recovery::inspect(journal)?;
    if recovery.corrupt_lines > 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "recovery required: {} unreadable journal records; inspect the journal with `veliqo --recover` before autonomous optimization",
                recovery.corrupt_lines
            ),
        ));
    }
    if !recovery.in_flight.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "recovery required: {} interrupted operation(s) are unsettled; run `veliqo --recover` before autonomous optimization",
                recovery.in_flight.len()
            ),
        ));
    }
    Ok(())
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64
}
fn default_cooldown() -> u64 {
    60
}
fn default_interval() -> u64 {
    900
}
fn default_depth() -> u32 {
    256
}
fn default_budget() -> u64 {
    300
}
fn default_space() -> u64 {
    1 << 30
}
fn default_workers() -> usize {
    4
}

/// Versioned, declarative runtime configuration. Relative paths resolve beside the file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfig {
    /// Version of the producing tool or schema.
    pub version: u32,
    /// Roots included in this configuration snapshot.
    pub paths: Vec<PathBuf>,
    /// Optional path to the policy configuration.
    pub policy: Option<PathBuf>,
    #[serde(default = "default_cooldown")]
    /// Cooldown, in seconds.
    pub cooldown_seconds: u64,
    #[serde(default = "default_interval")]
    /// Reconcile, in seconds.
    pub reconcile_seconds: u64,
    #[serde(default = "default_depth")]
    /// Maximum configured queue depth.
    pub queue_depth: u32,
    #[serde(default = "default_budget")]
    /// Budget, in seconds.
    pub budget_seconds: u64,
    #[serde(default = "default_space")]
    /// Min free, in bytes.
    pub min_free_bytes: u64,
    #[serde(default = "default_workers")]
    /// Maximum number of runtime workers.
    pub max_workers: usize,
}

impl RuntimeConfig {
    /// Read and validate runtime configuration from the supplied file.
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        let text = fs::read_to_string(&path)?;
        let mut config: Self = toml::from_str(&text).map_err(|e| invalid(e.to_string()))?;
        let base = path
            .parent()
            .ok_or_else(|| invalid("configuration has no parent"))?;
        for root in &mut config.paths {
            if root.is_relative() {
                *root = base.join(&*root);
            }
            let meta = fs::symlink_metadata(&*root)?;
            if !meta.is_dir() || crate::system::NativeBackend.is_link(&meta) {
                return Err(invalid(
                    "runtime roots must be directories and not symlinks",
                ));
            }
            *root = fs::canonicalize(&*root)?;
            if crate::policy::protection::directory(root) {
                return Err(invalid("protected runtime root"));
            }
        }
        config.paths.sort();
        let mut roots: Vec<PathBuf> = Vec::new();
        for path in &config.paths {
            if !roots.iter().any(|root| path.starts_with(root)) {
                roots.push(path.clone());
            }
        }
        config.paths = roots;
        if let Some(policy) = &mut config.policy
            && policy.is_relative()
        {
            *policy = base.join(&*policy);
        }
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != 1
            || self.paths.is_empty()
            || self.paths.len() > self.queue_depth as usize
            || self.queue_depth == 0
            || self.queue_depth > 100_000
            || self.max_workers == 0
            || self.max_workers > 256
            || self.cooldown_seconds > 86400
            || self.reconcile_seconds == 0
            || self.reconcile_seconds > 86400
            || self.budget_seconds == 0
            || self.budget_seconds > 86400
        {
            return Err(invalid("invalid runtime version or scheduling bounds"));
        }
        Ok(())
    }
}

/// Internal snapshot binds each configured root to its native identity.
/// Old snapshots must be explicitly reloaded before they can schedule work.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredConfig {
    config: RuntimeConfig,
    root_ids: Vec<FileId>,
}

fn root_identity(path: &Path) -> io::Result<FileId> {
    let backend = crate::system::NativeBackend;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || backend.is_link(&metadata) || fs::canonicalize(path)? != path {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("runtime root changed: {}", path.display()),
        ));
    }
    backend
        .stamp_path_with_metadata(path, &metadata)?
        .id
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "runtime root identity unavailable",
            )
        })
}

impl StoredConfig {
    fn capture(config: RuntimeConfig) -> io::Result<Self> {
        let root_ids = config
            .paths
            .iter()
            .map(|path| root_identity(path))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self { config, root_ids })
    }

    fn decode(encoded: &str) -> io::Result<Self> {
        let stored: Self = serde_json::from_str(encoded).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid runtime snapshot; reload configuration: {error}"),
            )
        })?;
        stored.config.validate()?;
        if stored.root_ids.len() != stored.config.paths.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "runtime root identities missing; reload configuration",
            ));
        }
        if stored
            .config
            .paths
            .windows(2)
            .any(|pair| pair[0] >= pair[1] || pair[1].starts_with(&pair[0]))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "runtime roots overlap or are unordered; reload configuration",
            ));
        }
        Ok(stored)
    }

    fn validate_paths(&self, paths: &[PathBuf]) -> io::Result<()> {
        let mut checked = std::collections::BTreeSet::new();
        for path in paths {
            let Some(index) = self
                .config
                .paths
                .partition_point(|root| root <= path)
                .checked_sub(1)
            else {
                return Err(invalid("path is outside the runtime snapshot"));
            };
            if !path.starts_with(&self.config.paths[index]) {
                return Err(invalid("path is outside the runtime snapshot"));
            }
            if checked.insert(index) {
                let root = &self.config.paths[index];
                if root_identity(root)? != self.root_ids[index] {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "runtime root changed; reload configuration: {}",
                            root.display()
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Controls a queue without requiring a running daemon.
#[derive(Debug, Clone)]
pub struct Runtime {
    directory: PathBuf,
    /// Journal_override for the recovery gate; `None` uses the platform
    /// journal the optimizer itself writes to.
    journal_path: Option<PathBuf>,
}
impl Runtime {
    /// Use the given directory for runtime state and the platform default journal.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            journal_path: None,
        }
    }

    fn journal(&self) -> crate::persistence::JsonlJournal {
        match &self.journal_path {
            Some(path) => crate::persistence::JsonlJournal::new(Some(path.clone())),
            None => crate::persistence::JsonlJournal::platform_default(),
        }
    }
    /// Resolve the default runtime state directory for this user.
    pub fn default_location() -> io::Result<Self> {
        Ok(Self::new(runtime::state_directory()?))
    }
    /// Borrow the runtime state directory path.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    fn queue(&self) -> io::Result<Queue> {
        Queue::open(&self.directory)
    }

    /// Parse and validate everything before atomically switching the active snapshot.
    pub fn configure(&self, file: &Path, enabled: bool) -> io::Result<()> {
        self.store_config(file, Some(enabled))
    }

    /// Atomically reload configuration while preserving the current enable state.
    pub fn reload(&self, file: &Path) -> io::Result<()> {
        self.store_config(file, None)
    }

    fn store_config(&self, file: &Path, enabled: Option<bool>) -> io::Result<()> {
        let config = RuntimeConfig::from_file(file)?;
        runtime::ensure_directory(&self.directory)?;
        let directory = fs::canonicalize(&self.directory)?;
        if config
            .paths
            .iter()
            .any(|root| directory.starts_with(root) || root.starts_with(&directory))
        {
            return Err(invalid("runtime state and watched roots must not overlap"));
        }
        let policy = config.policy.as_ref().map(fs::read_to_string).transpose()?;
        if let Some(text) = &policy {
            crate::policy::PolicySnapshot::from_text(text)?;
        }
        let stored = StoredConfig::capture(config)?;
        let encoded = serde_json::to_string(&stored).map_err(io::Error::other)?;
        let mut hash = blake3::Hasher::new();
        hash.update(encoded.as_bytes());
        hash.update(&[u8::from(policy.is_some())]);
        if let Some(text) = &policy {
            hash.update(text.as_bytes());
        }
        let digest = hash.finalize().to_hex();
        let mut queue = self.queue()?;
        match enabled {
            Some(enabled) => queue.configure(&digest, &encoded, policy.as_deref(), enabled),
            None => queue.reload(&digest, &encoded, policy.as_deref()),
        }
    }
    /// Install the platform user service. Roll back the enable flag on failure.
    /// SDK hosts should use `enable_service_with` with the Veliqo CLI executable.
    pub fn enable_service(&self) -> io::Result<()> {
        self.enable_service_with(&std::env::current_exe()?)
    }
    /// Enable the platform service using the supplied executable path. On installation failure, restore the prior disabled state.
    pub fn enable_service_with(&self, executable: &Path) -> io::Result<()> {
        let executable = fs::canonicalize(executable)?;
        if !executable.is_file() {
            return Err(invalid("service executable must be a file"));
        }
        let was_enabled = self.status()?.enabled;
        self.enable()?;
        let result = (|| {
            let state = fs::canonicalize(&self.directory)?;
            service::install(&executable, &state)
        })();
        if result.is_err() && !was_enabled {
            self.disable()?;
        }
        result
    }
    /// Disable scheduling and uninstall the platform service.
    pub fn disable_service(&self) -> io::Result<()> {
        self.disable()?;
        service::uninstall(&fs::canonicalize(&self.directory)?)
    }

    /// Explicit one-shot execution does not enable automation.
    pub fn run_once(&self, cancel: &CancellationToken) -> io::Result<Vec<crate::OptimizeReport>> {
        let _owner = ProcessLock::acquire(&self.directory.join("scheduler.lock.sqlite"))?;
        if self.status()?.paused {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "runtime is paused",
            ));
        }
        let snapshot = self
            .queue()?
            .active()?
            .ok_or_else(|| invalid("configure the runtime first"))?;
        let stored = StoredConfig::decode(&snapshot.config)?;
        let config = &stored.config;
        stored.validate_paths(&config.paths)?;
        let policy_path = snapshot
            .policy
            .as_deref()
            .map(|text| self.materialize_policy(text))
            .transpose()?;
        let mut reports = Vec::new();
        let mut monitor = crate::system::runtime_resources::Monitor::default();
        let mut controller = Controller::default();
        for path in &config.paths {
            if cancel.is_cancelled() {
                break;
            }
            let sample = monitor.sample(path);
            let decision = controller.evaluate_sample(&sample, config);
            if decision.workers == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "resource pressure",
                ));
            }
            let options = OptimizeConfig {
                paths: vec![path.clone()],
                policy_path: policy_path.clone(),
                threads: Some(decision.workers),
                pause_compression_on_pressure: true,
                protect_hot_files: true,
                ..OptimizeConfig::default().with_profile(Profile::Adaptive)
            };
            let report = self.optimize_with_budget(&options, path, &stored, cancel, None)?;
            let interrupted = report.interrupted;
            reports.push(report);
            if interrupted {
                break;
            }
        }
        Ok(reports)
    }

    /// Return the current status.
    pub fn status(&self) -> io::Result<runtime::Status> {
        self.queue()?.status()
    }
    /// Read up to the requested number of recent jobs.
    pub fn jobs(&self, limit: u32) -> io::Result<Vec<runtime::JobInfo>> {
        self.queue()?.jobs(limit)
    }
    /// Enable automatic scheduling in the runtime state.
    pub fn enable(&self) -> io::Result<()> {
        let queue = self.queue()?;
        if queue.active()?.is_none() {
            return Err(invalid("configure the runtime first"));
        }
        queue.set_enabled(true)
    }
    /// Disable automatic scheduling in the runtime state.
    pub fn disable(&self) -> io::Result<()> {
        self.queue()?.set_enabled(false)
    }
    /// Pause the runtime scheduler.
    pub fn pause(&self) -> io::Result<()> {
        self.queue()?.set_paused(true)
    }
    /// Resume the runtime scheduler.
    pub fn resume(&self) -> io::Result<()> {
        self.queue()?.set_paused(false)
    }
    /// Request cancellation of pending work.
    pub fn cancel(&self, id: i64) -> io::Result<bool> {
        self.queue()?.cancel(id)
    }

    /// Enqueue current roots once. Execution still respects pause and resource gates.
    pub fn schedule(&self) -> io::Result<()> {
        let mut queue = self.queue()?;
        let snap = queue
            .active()?
            .ok_or_else(|| invalid("configure the runtime first"))?;
        let stored = StoredConfig::decode(&snap.config)?;
        stored.validate_paths(&stored.config.paths)?;
        queue.reconcile(&stored.config.paths, snap.id)
    }

    /// Run until disabled or cancelled. Only one scheduler may own this directory.
    pub fn run(&self, cancel: &CancellationToken) -> io::Result<()> {
        let mut monitor = crate::system::runtime_resources::Monitor::default();
        self.run_with_sampler(cancel, |path| monitor.sample(path))
    }

    fn run_with_sampler(
        &self,
        cancel: &CancellationToken,
        mut sample_resources: impl FnMut(&Path) -> crate::system::runtime_resources::Sample,
    ) -> io::Result<()> {
        runtime::ensure_directory(&self.directory)?;
        let _owner = ProcessLock::acquire(&self.directory.join("scheduler.lock.sqlite"))?;
        let mut queue = self.queue()?;
        queue.recover(now())?;
        // The content index supplies advisory hints when the queue has no
        // result for this snapshot. Queue observations remain authoritative.
        let performance_index =
            crate::persistence::IndexConfig::for_optimization(&OptimizeConfig::default()).and_then(
                |settings| match crate::persistence::ChunkIndex::open(
                    &settings,
                    crate::core::chunking::Params::default().fingerprint(),
                ) {
                    Ok(index) => Some(index),
                    Err(error) => {
                        eprintln!("runtime performance history unavailable: {error}");
                        None
                    }
                },
            );
        // Check the SQLite generation once per discovery batch. Hints may be
        // stale within a batch; they can only affect queue ordering.
        let mut performance_snapshot: Option<crate::persistence::index::PerformanceSnapshot> = None;
        let mut performance_checks = 256_usize;
        let (sender, receiver) = mpsc::sync_channel::<notify::Result<Event>>(1024);
        let overflow = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&overflow);
        let mut watcher = notify::recommended_watcher(move |event| {
            if sender.try_send(event).is_err() {
                flag.store(true, Ordering::Relaxed);
            }
        })
        .map_err(io::Error::other)?;
        let mut active = None;
        let mut next_reconcile = Instant::now();
        let mut controller = Controller::default();
        let mut volumes = std::collections::HashMap::<VolumeKey, Controller>::new();
        let mut pending = None;
        let mut watched: Vec<std::path::PathBuf> = Vec::new();
        while !cancel.is_cancelled() {
            let status = queue.status()?;
            if !status.enabled {
                break;
            }
            let snap = queue
                .active()?
                .ok_or_else(|| invalid("runtime has no active snapshot"))?;
            let stored = StoredConfig::decode(&snap.config)?;
            let config = &stored.config;
            if active != Some(snap.id) {
                stored.validate_paths(&config.paths)?;
                for root in &watched {
                    watcher.unwatch(root).map_err(io::Error::other)?;
                }
                for root in &config.paths {
                    watcher
                        .watch(root, RecursiveMode::Recursive)
                        .map_err(io::Error::other)?;
                }
                watched.clone_from(&config.paths);
                active = Some(snap.id);
                next_reconcile = Instant::now();
            }
            let root = &config.paths[0];
            let mut sample = sample_resources(root);
            // Disk space and probe latency are checked for the claimed job's
            // volume below; one full volume must not block other volumes.
            sample.resources.available_disk_bytes = Some(u64::MAX);
            sample.metadata_latency = Duration::ZERO;
            let decision = controller.evaluate_sample(&sample, config);
            let mut full =
                overflow.swap(false, Ordering::Relaxed) || Instant::now() >= next_reconcile;
            for event in pending.take().into_iter().chain(
                receiver.try_iter().take(
                    (decision.queue_budget.max(1) as usize)
                        .saturating_mul(4)
                        .min(1024),
                ),
            ) {
                match event {
                    Ok(event) if !event.need_rescan() => {
                        if matches!(event.kind, EventKind::Access(_)) {
                            continue;
                        }
                        for path in event.paths {
                            if let Some(dir) = affected(&path, &config.paths)
                                && let Some(name) = dir.to_str()
                            {
                                queue.discover(name, snap.id)?;
                            }
                        }
                    }
                    _ => full = true,
                }
            }
            if full {
                queue.reconcile(&config.paths, snap.id)?;
                next_reconcile = Instant::now() + Duration::from_secs(config.reconcile_seconds);
            }
            if !status.paused && decision.workers > 0 {
                for _ in 0..decision.queue_budget.clamp(1, 32) {
                    let Some(directory) = queue.next_directory(snap.id)? else {
                        break;
                    };
                    let path = Path::new(&directory);
                    stored.validate_paths(&[path.to_path_buf()])?;
                    let entries = if fs::canonicalize(path).ok().as_deref() == Some(path)
                        && config.paths.iter().any(|root| path.starts_with(root))
                        && !crate::policy::protection::directory(path)
                    {
                        fs::read_dir(path)
                    } else {
                        Err(io::Error::new(io::ErrorKind::NotFound, "directory changed"))
                    };
                    let mut children = Vec::new();
                    let mut files = Vec::new();
                    let mut has_files = false;
                    match entries {
                        Ok(entries) => {
                            for entry in entries {
                                let entry = match entry {
                                    Ok(entry) => entry,
                                    Err(error) => {
                                        eprintln!("runtime discovery {}: {error}", path.display());
                                        continue;
                                    }
                                };
                                let kind = match entry.file_type() {
                                    Ok(kind) => kind,
                                    Err(error) => {
                                        eprintln!(
                                            "runtime discovery {}: {error}",
                                            entry.path().display()
                                        );
                                        continue;
                                    }
                                };
                                let child = entry.path();
                                if kind.is_dir() && !crate::policy::protection::directory(&child) {
                                    if let Some(name) = child.to_str() {
                                        children.push(name.to_owned());
                                    }
                                } else if kind.is_file() && !crate::policy::protection::file(&child)
                                {
                                    has_files = true;
                                    if let Some(name) = child.to_str() {
                                        match entry.metadata() {
                                            Ok(metadata) if metadata.is_file() => {
                                                files.push((name.to_owned(), metadata.len()));
                                            }
                                            Ok(_) => {}
                                            Err(error) => eprintln!(
                                                "runtime discovery {}: {error}",
                                                child.display()
                                            ),
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) => eprintln!("runtime discovery {}: {error}", path.display()),
                    }
                    if has_files && let Some(index) = &performance_index {
                        if performance_checks >= 256 {
                            let current = performance_snapshot.as_ref().is_some_and(|snapshot| {
                                snapshot.is_current(index).unwrap_or(false)
                            });
                            if !current {
                                performance_snapshot = match index.performance_snapshot() {
                                    Ok(snapshot) => snapshot,
                                    Err(error) => {
                                        eprintln!(
                                            "runtime performance snapshot unavailable: {error}"
                                        );
                                        None
                                    }
                                };
                            }
                            performance_checks = 0;
                        }
                        performance_checks += 1;
                        if let Err(error) = hint_from_performance(
                            index,
                            performance_snapshot.as_ref(),
                            &queue,
                            path,
                            snap.id,
                        ) {
                            eprintln!("runtime performance hint {}: {error}", path.display());
                        }
                    }
                    if has_files
                        && !queue.enqueue_with_cooldown(
                            &directory,
                            snap.id,
                            now(),
                            config.queue_depth,
                            config.cooldown_seconds,
                        )?
                        && !queue.has_pending(&directory, snap.id)?
                    {
                        break;
                    }
                    queue.expand(&directory, snap.id, &children, &files)?;
                }
            }
            if !status.paused && decision.workers > 0 {
                for _ in 0..decision.queue_budget.clamp(1, 32) {
                    let Some(job) = queue.claim(now())? else {
                        break;
                    };
                    let job_path = Path::new(&job.path);
                    let probe = Instant::now();
                    sample.resources.available_disk_bytes =
                        crate::system::free_space(job_path).ok();
                    sample.metadata_latency = probe.elapsed();
                    let volume_decision = volumes
                        .entry(volume_key(job_path))
                        .or_default()
                        .evaluate_sample(&sample, config);
                    let Some(workers) = admitted_workers(decision.workers, volume_decision.workers)
                    else {
                        queue.finish(
                            job.id,
                            JobState::Retry,
                            now().saturating_add(30),
                            Some("stopped"),
                        )?;
                        continue;
                    };
                    let snapshot = queue.snapshot(job.snapshot)?;
                    let saved = StoredConfig::decode(&snapshot.config)?;
                    let result = self.execute(
                        &job,
                        &saved,
                        snapshot.policy.as_deref(),
                        workers.min(saved.config.max_workers),
                        cancel,
                        performance_index.as_ref(),
                    );
                    match result {
                        Ok(Some(report)) if !report.interrupted => {
                            controller.observe(report.scan.logical_bytes, report.duration.total_ms);
                            let priority = priority(&PriorityFacts {
                                expected_savings: report.space.freed_estimated_bytes,
                                cost_ms: report.duration.total_ms.min(u128::from(u64::MAX)) as u64,
                                access_impact: u8::from(
                                    sample.foreground_cpu_fraction.is_some_and(|n| n >= 0.35),
                                ) * 50,
                                storage_pressure: u8::from(
                                    sample.resources.available_disk_bytes.is_some_and(|n| {
                                        n < config.min_free_bytes.saturating_mul(4)
                                    }),
                                ) * 50,
                                stability: 100,
                                retry_eligible: true,
                            });
                            queue.record_observation(
                                job.id,
                                priority,
                                report.space.freed_estimated_bytes,
                                now(),
                            )?;
                            queue.finish(job.id, JobState::Completed, now(), None)?;
                        }
                        Ok(None) => queue.finish(job.id, JobState::Completed, now(), None)?,
                        result => {
                            let stopped = queue.should_stop(job.id)?;
                            let deferred = matches!(&result, Ok(Some(report)) if report.interrupted)
                                || matches!(&result, Err(error) if error.kind() == io::ErrorKind::Interrupted);
                            if stopped || deferred {
                                // A cancellation remains cancelled; pause/disable requeues.
                                let cancelled = queue.is_cancelled(job.id)?;
                                queue.finish(
                                    job.id,
                                    if cancelled {
                                        JobState::Cancelled
                                    } else {
                                        JobState::Retry
                                    },
                                    if stopped {
                                        now()
                                    } else {
                                        now().saturating_add(30)
                                    },
                                    Some("stopped"),
                                )?;
                            } else {
                                let delay = retry_delay(job.attempts.saturating_add(1));
                                let state = if job.attempts >= 4 {
                                    JobState::Failed
                                } else {
                                    JobState::Retry
                                };
                                let message = result
                                    .err()
                                    .map(|e| e.to_string())
                                    .unwrap_or_else(|| "execution interrupted".into());
                                queue.finish(
                                    job.id,
                                    state,
                                    now().saturating_add(delay as i64),
                                    Some(&message),
                                )?;
                            }
                        }
                    }
                }
            }
            pending = receiver
                .recv_timeout(Duration::from_secs(decision.interval_seconds))
                .ok();
        }
        Ok(())
    }

    fn execute(
        &self,
        job: &runtime::Job,
        stored: &StoredConfig,
        policy: Option<&str>,
        workers: usize,
        stop: &CancellationToken,
        performance_index: Option<&crate::persistence::ChunkIndex>,
    ) -> io::Result<Option<crate::OptimizeReport>> {
        let config = &stored.config;
        let path = PathBuf::from(&job.path);
        stored.validate_paths(std::slice::from_ref(&path))?;
        let actual = fs::canonicalize(&path)?;
        if actual != path
            || !config.paths.iter().any(|root| actual.starts_with(root))
            || crate::policy::protection::directory(&actual)
        {
            return Err(invalid("job root changed or is outside its snapshot"));
        }
        let policy_path = policy
            .map(|text| self.materialize_policy(text))
            .transpose()?;
        // A directory is one durable unit. Child directories have their own
        // frontier entries, so a restart never requires rescanning the tree.
        let mut files = Vec::new();
        for entry in fs::read_dir(&actual)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && !crate::policy::protection::file(&entry.path()) {
                files.push(entry.path());
            }
        }
        if files.is_empty() {
            return Ok(None);
        }
        // Include size matches from other discovered directories. Recheck each
        // path against the snapshot and volume before letting the optimizer hash it.
        let volume = volume_key(&actual);
        for (candidate, bytes) in self.queue()?.candidates(
            path.to_str().ok_or_else(|| invalid("non UTF-8 job path"))?,
            job.snapshot,
        )? {
            let candidate = PathBuf::from(candidate);
            if !config.paths.iter().any(|root| candidate.starts_with(root))
                || crate::policy::protection::file(&candidate)
                || fs::canonicalize(&candidate).ok().as_deref() != Some(&candidate)
            {
                continue;
            }
            if fs::symlink_metadata(&candidate)
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() == bytes)
                && volume_key(&candidate) == volume
            {
                files.push(candidate);
            }
        }
        files.sort();
        files.dedup();
        let scope = if files.iter().all(|file| file.starts_with(&actual)) {
            performance_index.and_then(|index| {
                let ids = files.iter().map(|file| {
                    crate::system::NativeBackend
                        .stamp_path(file)
                        .ok()
                        .and_then(|stamp| stamp.id)
                });
                match crate::system::performance::RunScope::capture(
                    index,
                    std::slice::from_ref(&actual),
                    ids,
                ) {
                    Ok(scope) => scope,
                    Err(error) => {
                        eprintln!("runtime performance scope {}: {error}", actual.display());
                        None
                    }
                }
            })
        } else {
            None
        };
        let options = OptimizeConfig {
            paths: files,
            threads: Some(workers),
            policy_path,
            pause_compression_on_pressure: true,
            protect_hot_files: true,
            ..OptimizeConfig::default().with_profile(Profile::Adaptive)
        };
        let report = self.optimize_with_budget(&options, &path, stored, stop, Some(job.id))?;
        if let (Some(index), Some(scope)) = (performance_index, scope) {
            let predictions = crate::domain::access::PredictionSummary {
                unknown: report.scan.files,
                ..Default::default()
            };
            if let Err(error) = scope.save(index, report.report(), predictions) {
                eprintln!("runtime performance result {}: {error}", actual.display());
            }
        }
        Ok(Some(report))
    }

    fn optimize_with_budget(
        &self,
        options: &OptimizeConfig,
        path: &Path,
        stored: &StoredConfig,
        stop: &CancellationToken,
        id: Option<i64>,
    ) -> io::Result<crate::OptimizeReport> {
        let config = &stored.config;
        stored.validate_paths(&options.paths)?;
        recovery_gate(&self.journal())?;
        let token = CancellationToken::new();
        if stop.is_cancelled() {
            token.cancel();
        }
        let finished = AtomicBool::new(false);
        let start = Instant::now();
        std::thread::scope(|scope| {
            let monitor = scope.spawn(|| {
                let queue = self.queue();
                let mut resources = crate::system::runtime_resources::Monitor::default();
                let mut controller = Controller::default();
                resources.sample(path);
                let mut next_sample = Instant::now() + Duration::from_secs(2);
                while !finished.load(Ordering::Acquire) {
                    if Instant::now() >= next_sample {
                        if stored.validate_paths(&options.paths).is_err() {
                            token.cancel();
                            break;
                        }
                        let sample = resources.sample(path);
                        let decision = controller.evaluate_sample(&sample, config);
                        if decision.workers < options.threads.unwrap_or(1) {
                            // Worker pools are fixed for a run. Stop cooperatively
                            // so the next attempt can use the reduced budget.
                            token.cancel();
                            break;
                        }
                        next_sample = Instant::now() + Duration::from_secs(2);
                    }
                    if stop.is_cancelled()
                        || start.elapsed() >= Duration::from_secs(config.budget_seconds)
                        || queue.as_ref().map_or(true, |q| match id {
                            Some(id) => q.should_stop(id).unwrap_or(true),
                            None => q.status().map_or(true, |status| status.paused),
                        })
                    {
                        token.cancel();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            let result = Optimizer::new().optimize(options, &token);
            finished.store(true, Ordering::Release);
            if monitor.join().is_err() {
                return Err(io::Error::other("runtime monitor failed"));
            }
            result
        })
    }

    // Content addressed, create-only files let both native backends read the same snapshot.
    fn materialize_policy(&self, text: &str) -> io::Result<PathBuf> {
        let dir = self.directory.join("policies");
        runtime::ensure_directory(&dir)?;
        let path = dir.join(format!("{}.toml", blake3::hash(text.as_bytes()).to_hex()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&path)?;
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || fs::read_to_string(&path)? != text
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "policy snapshot changed",
                    ));
                }
            }
            Err(error) => return Err(error),
        }
        Ok(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum VolumeKey {
    #[cfg(unix)]
    Device(u64),
    Root(PathBuf),
}

// Every admission limit must permit work, including when a path disappears.
fn admitted_workers(global: usize, volume: usize) -> Option<usize> {
    let workers = global.min(volume);
    (workers > 0).then_some(workers)
}

fn volume_key(path: &Path) -> VolumeKey {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(metadata) = fs::metadata(path) {
            return VolumeKey::Device(metadata.dev());
        }
    }
    // On platforms without a device ID, group paths by their root prefix.
    VolumeKey::Root(path.components().take(2).collect())
}

fn affected(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    if !roots.iter().any(|root| path.starts_with(root)) || crate::policy::protection::file(path) {
        return None;
    }
    let mut candidate = path;
    loop {
        match fs::symlink_metadata(candidate) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(meta) => {
                let actual = fs::canonicalize(candidate).ok()?;
                let dir = if meta.is_dir() {
                    actual
                } else {
                    actual.parent()?.to_path_buf()
                };
                return (roots.iter().any(|root| dir.starts_with(root))
                    && !crate::policy::protection::directory(&dir))
                .then_some(dir);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                candidate = candidate.parent()?;
            }
            Err(_) => return None,
        }
    }
}

/// Return the retry delay in seconds with exponential backoff capped at one hour.
pub fn retry_delay(attempt: u32) -> u64 {
    5u64.saturating_mul(1u64 << attempt.min(10)).min(3600)
}

/// Estimates are used only to order work; filesystem safety checks remain mandatory.
#[derive(Debug, Clone, Copy)]
pub struct PriorityFacts {
    /// Estimated bytes that the job may reclaim.
    pub expected_savings: u64,
    /// Cost, in milliseconds.
    pub cost_ms: u64,
    /// Expected access impact, from 0 to 100.
    pub access_impact: u8,
    /// Storage pressure, from 0 to 100.
    pub storage_pressure: u8,
    /// Confidence that the result will remain useful, from 0 to 100.
    pub stability: u8,
    /// Whether the job may be attempted again.
    pub retry_eligible: bool,
}

/// Higher scores run first. Unknown paths receive a discovery score of one.
pub fn priority(facts: &PriorityFacts) -> i64 {
    if !facts.retry_eligible || facts.expected_savings == 0 || facts.stability == 0 {
        return 0;
    }
    let score = u128::from(facts.expected_savings)
        .saturating_mul(u128::from(facts.stability.min(100)))
        .saturating_mul(100 + u128::from(facts.storage_pressure.min(100)))
        / (u128::from(facts.cost_ms) + 1000)
        / (100 + u128::from(facts.access_impact.min(100)));
    (score.min((i64::MAX - 2) as u128) as i64) + 2
}

fn hint_from_performance(
    index: &crate::persistence::ChunkIndex,
    snapshot: Option<&crate::persistence::index::PerformanceSnapshot>,
    queue: &Queue,
    path: &Path,
    queue_snapshot: i64,
) -> io::Result<()> {
    let candidates = snapshot.map(|snapshot| snapshot.candidates(path));
    if candidates.is_some_and(|candidates| candidates.is_empty()) {
        return Ok(());
    }
    let Some(id) = crate::system::NativeBackend.stamp_path(path)?.id else {
        return Ok(());
    };
    let identity = crate::system::NativeBackend.volume_id(path)?;
    let fallback;
    let run = if let Some(candidates) = candidates {
        candidates
            .iter()
            .find(|hint| hint.volume == id.volume && hint.identity == identity)
            .map(|hint| &hint.run)
    } else {
        fallback = index.latest_performance(id.volume, &identity, path)?;
        fallback.as_ref()
    };
    let Some(run) = run else {
        return Ok(());
    };
    let expires = run.observed_unix_seconds.saturating_add(7 * 86400);
    if run.architecture != std::env::consts::ARCH
        || run.observed_unix_seconds > now()
        || expires < now()
    {
        return Ok(());
    }
    let predictions = run.predictions;
    let total = predictions
        .hot
        .saturating_add(predictions.warm)
        .saturating_add(predictions.cold)
        .saturating_add(predictions.write_intensive)
        .saturating_add(predictions.unknown);
    let access_impact = if total == 0 {
        50
    } else {
        (u128::from(predictions.hot.saturating_add(predictions.write_intensive))
            .saturating_mul(100)
            / u128::from(total))
        .min(100) as u8
    };
    let stability = predictions
        .confidence_sum
        .checked_div(total)
        .unwrap_or(25)
        .clamp(25, 100) as u8;
    let score = priority(&PriorityFacts {
        expected_savings: run.estimated_freed_bytes,
        cost_ms: run.elapsed_ms,
        access_impact,
        storage_pressure: 0,
        stability,
        retry_eligible: true,
    });
    let path = path.to_str().ok_or_else(|| invalid("non UTF-8 job path"))?;
    queue.hint_priority(path, queue_snapshot, score, expires, now())
}

/// Deterministic pressure controller with two healthy samples required to resume.
#[derive(Default)]
pub struct Controller {
    healthy: u8,
    paused: bool,
    last_rate: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Workload classification used to schedule work.
pub enum Workload {
    /// No interactive workload was reported.
    Background,
    /// Foreground activity is present.
    Interactive,
    /// The system reports an active workload.
    Busy,
    /// Resource pressure limits further work.
    Pressure,
}
#[derive(Debug, Clone, Copy)]
/// Decision and the reasons that explain it.
pub struct Decision {
    /// Number of workers selected by the scheduler.
    pub workers: usize,
    /// Interval, in seconds.
    pub interval_seconds: u64,
    /// Maximum queued work admitted by this decision.
    pub queue_budget: u32,
    /// Workload class used to make the scheduling decision.
    pub workload: Workload,
}
impl Controller {
    /// Signals are advisory; unknown counters retain the conservative baseline.
    pub fn evaluate_sample(
        &mut self,
        sample: &crate::system::runtime_resources::Sample,
        config: &RuntimeConfig,
    ) -> Decision {
        let mut resources = sample.resources.clone();
        if sample.on_battery == Some(true) {
            resources.low_power_mode = Some(true);
        }
        let mut decision = self.evaluate(&resources, config, Some(sample.metadata_latency));
        if decision.workers == 0 {
            return decision;
        }
        let interactive = sample.foreground_cpu_fraction.is_some_and(|n| n >= 0.35);
        let busy = sample.cpu_fraction.is_some_and(|n| n >= 0.65)
            || sample
                .bytes_per_second
                .is_some_and(|n| n >= 128 * 1024 * 1024)
            || self.last_rate.is_some_and(|n| n > 0 && n < 1024 * 1024);
        if interactive || busy {
            decision.workers = 1;
            decision.queue_budget = 1;
            decision.interval_seconds = 5;
            decision.workload = if interactive {
                Workload::Interactive
            } else {
                Workload::Busy
            };
        }
        decision
    }
    /// Record the supplied observation.
    pub fn observe(&mut self, bytes: u64, elapsed_ms: u128) {
        if let Some(rate) = u128::from(bytes)
            .saturating_mul(1000)
            .checked_div(elapsed_ms)
        {
            self.last_rate = Some(rate.min(u128::from(u64::MAX)) as u64);
        }
    }
    /// Evaluate the supplied evidence against the current policy.
    pub fn evaluate(
        &mut self,
        sample: &crate::domain::ResourceSnapshot,
        config: &RuntimeConfig,
        io_latency: Option<Duration>,
    ) -> Decision {
        let pressure = sample.pressure_reason().is_some()
            || sample
                .available_disk_bytes
                .is_none_or(|n| n < config.min_free_bytes)
            || io_latency.is_some_and(|d| d >= Duration::from_millis(100));
        if pressure {
            self.paused = true;
            self.healthy = 0;
        } else {
            self.healthy = self.healthy.saturating_add(1);
            if self.healthy >= 2 {
                self.paused = false;
            }
        }
        if self.paused {
            return Decision {
                workers: 0,
                interval_seconds: 5,
                queue_budget: 0,
                workload: Workload::Pressure,
            };
        }
        let cpus = sample.parallelism.unwrap_or(1).max(1);
        let busy = sample
            .load_average
            .is_some_and(|load| load.is_finite() && load >= cpus as f64 * 0.5)
            || sample.thermal_level.as_deref() == Some("fair");
        let workers = if busy {
            1
        } else {
            config.max_workers.min((cpus / 2).max(1))
        };
        Decision {
            workers,
            interval_seconds: if busy { 5 } else { 1 },
            queue_budget: if busy {
                1
            } else {
                config.queue_depth.min((workers * 8) as u32)
            },
            workload: if busy {
                Workload::Busy
            } else {
                Workload::Background
            },
        }
    }
}

pub mod service;

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
