//! Optional, foreground continuous optimization. Native events are hints:
//! overflow, errors and periodic intervals trigger a full rescan.

use crate::{
    CancellationToken, OptimizeConfig, OptimizeReport, Optimizer,
    domain::{
        ResourceSnapshot,
        filesystem::{FileId, FilesystemBackend},
        optimization::IncrementalHints,
    },
};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::{Duration, Instant},
};

const QUEUE_SIZE: usize = 1024;
const MAX_EVENT_PATHS: usize = 64;
const MAX_PENDING: usize = 4096;
const POLL: Duration = Duration::from_millis(200);
const PRESSURE_RETRY: Duration = Duration::from_secs(5);

/// Scheduling options for an explicitly started watch. No background service
/// is installed or started by a normal optimization.
#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Time to collect filesystem hints before reconciling.
    pub debounce: Duration,
    /// Interval between full reconciliation scans.
    pub full_scan_interval: Duration,
    /// Pause when any watched volume has less free space. Zero disables this gate.
    pub min_free_bytes: u64,
    /// Pause on available low-power, thermal, memory or load signals.
    pub pause_on_pressure: bool,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(2),
            full_scan_interval: Duration::from_secs(15 * 60),
            min_free_bytes: 1 << 30,
            pause_on_pressure: true,
        }
    }
}

/// Backs the reconciliation scan off when a full scan found nothing to do,
/// up to twice the configured interval. Any work resets it.
fn next_full_interval(configured: Duration, current: Duration, did_work: bool) -> Duration {
    if did_work {
        configured
    } else {
        current.saturating_mul(2).min(configured.saturating_mul(2))
    }
}

#[derive(Debug)]
/// Event emitted by the filesystem watcher.
pub enum WatchEvent {
    /// Work completed.
    Completed(Box<OptimizeReport>),
    /// Watching was paused for the supplied reason.
    Paused(String),
    /// Watching resumed after a pause.
    Resumed,
    /// The watcher reported a nonfatal warning.
    Warning(String),
}

struct Scope {
    roots: Vec<PathBuf>,
    root_ids: Vec<FileId>,
    excludes: Vec<std::ffi::OsString>,
    state_dir: Option<PathBuf>,
}

impl Scope {
    fn root_identity(root: &Path) -> io::Result<FileId> {
        let backend = crate::system::NativeBackend;
        let metadata = fs::symlink_metadata(root)?;
        if !metadata.is_dir() || backend.is_link(&metadata) || fs::canonicalize(root)? != root {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("watch root changed: {}", root.display()),
            ));
        }
        backend
            .stamp_path_with_metadata(root, &metadata)?
            .id
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "watch root identity unavailable",
                )
            })
    }

    fn new(config: &OptimizeConfig) -> io::Result<Self> {
        let mut roots = Vec::new();
        for root in &config.paths {
            let metadata = fs::symlink_metadata(root)?;
            if !metadata.is_dir() || crate::system::NativeBackend.is_link(&metadata) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "watch roots must be directories, not symlinks",
                ));
            }
            let root = fs::canonicalize(root)?;
            if crate::policy::protection::directory(&root) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("protected watch root: {}", root.display()),
                ));
            }
            roots.push(root);
        }
        roots.sort();
        let mut distinct: Vec<PathBuf> = Vec::new();
        for root in roots {
            if !distinct.iter().any(|parent| root.starts_with(parent)) {
                distinct.push(root);
            }
        }
        let state_dir = crate::persistence::default_cache_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .map(|path| fs::canonicalize(&path).unwrap_or(path));
        if distinct.iter().any(|root| {
            state_dir
                .as_ref()
                .is_some_and(|state| root.starts_with(state))
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot watch Veliqo's state directory",
            ));
        }
        let root_ids = distinct
            .iter()
            .map(|root| Self::root_identity(root))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            roots: distinct,
            root_ids,
            excludes: config.excludes.clone(),
            state_dir,
        })
    }

    fn contains(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    fn excluded(&self, path: &Path) -> bool {
        self.state_dir
            .as_ref()
            .is_some_and(|state| path.starts_with(state))
            || crate::policy::protection::file(path)
            || path
                .components()
                .any(|part| self.excludes.iter().any(|name| part.as_os_str() == name))
    }

    // A changed file triggers a scan of its directory, so nearby duplicates
    // can be found. Removed paths fall back to their nearest existing parent.
    fn affected(&self, path: &Path) -> Option<PathBuf> {
        if !self.contains(path) || self.excluded(path) {
            return None;
        }
        let mut candidate = path;
        loop {
            match fs::symlink_metadata(candidate) {
                Ok(meta) if crate::system::NativeBackend.is_link(&meta) => {
                    // A replacement may have removed a previously scanned
                    // file. Revisit its parent without following the link.
                    candidate = candidate.parent()?;
                    if !self.contains(candidate) || self.excluded(candidate) {
                        return None;
                    }
                }
                Ok(meta) => {
                    let actual = fs::canonicalize(candidate).ok()?;
                    if !self.contains(&actual) || self.excluded(&actual) {
                        return None;
                    }
                    let dir = if meta.is_dir() {
                        actual
                    } else {
                        actual.parent()?.to_path_buf()
                    };
                    return (self.contains(&dir) && !self.excluded(&dir)).then_some(dir);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    candidate = candidate.parent()?;
                    if !self.contains(candidate) || self.excluded(candidate) {
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn check_roots(&self) -> io::Result<()> {
        for (root, expected) in self.roots.iter().zip(&self.root_ids) {
            if Self::root_identity(root)? != *expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("watch root changed: {}", root.display()),
                ));
            }
        }
        Ok(())
    }
}

fn watcher(
    roots: &[PathBuf],
    sender: SyncSender<notify::Result<Event>>,
    overflow: Arc<AtomicBool>,
) -> io::Result<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if event
            .as_ref()
            .is_ok_and(|event| event.paths.len() > MAX_EVENT_PATHS)
            || sender.try_send(event).is_err()
        {
            overflow.store(true, Ordering::Relaxed);
        }
    })
    .map_err(io::Error::other)?;
    for root in roots {
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(io::Error::other)?;
    }
    Ok(watcher)
}

fn pressure(options: &WatchOptions, sample: &ResourceSnapshot) -> Option<&'static str> {
    if options.min_free_bytes > 0 {
        match sample.available_disk_bytes {
            None => return Some("free space unavailable"),
            Some(free) if free < options.min_free_bytes => return Some("low free space"),
            _ => {}
        }
    }
    options
        .pause_on_pressure
        .then(|| sample.pressure_reason())
        .flatten()
}

#[derive(Default)]
struct Pending {
    dirs: BTreeSet<PathBuf>,
    first: Option<Instant>,
    last: Option<Instant>,
    full: bool,
    rearm: bool,
    /// Something may have gone unobserved: overflow, a rescan request or a
    /// rearmed watcher. The persisted tree is discarded before the next scan.
    lost: bool,
}

impl Pending {
    fn record(&mut self, event: notify::Result<Event>, scope: &Scope, now: Instant) {
        let event = match event {
            Ok(event) if !event.need_rescan() => event,
            _ => {
                self.full = true;
                self.rearm = true;
                self.lost = true;
                return;
            }
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if event.paths.is_empty() {
            self.full = true;
            self.lost = true;
            return;
        }
        for path in event.paths {
            if scope.roots.contains(&path) {
                self.full = true;
                self.rearm = true;
                self.lost = true;
            } else if let Some(dir) = scope.affected(&path) {
                self.dirs.insert(dir);
                self.first.get_or_insert(now);
                self.last = Some(now);
                if self.dirs.len() > MAX_PENDING {
                    self.dirs.clear();
                    self.full = true;
                    self.rearm = true;
                    self.lost = true;
                }
            }
        }
    }

    fn ready(&self, now: Instant, debounce: Duration) -> bool {
        self.full
            || self
                .last
                .is_some_and(|last| now.duration_since(last) >= debounce)
            || self.first.is_some_and(|first| {
                now.duration_since(first) >= Duration::from_secs(10).max(debounce)
            })
    }

    fn take_paths(&mut self, roots: &[PathBuf]) -> Vec<PathBuf> {
        let paths = if self.full {
            roots.to_vec()
        } else {
            let mut paths: Vec<PathBuf> = Vec::new();
            for dir in &self.dirs {
                if !paths.iter().any(|parent| dir.starts_with(parent)) {
                    paths.push(dir.clone());
                }
            }
            paths
        };
        self.dirs.clear();
        self.first = None;
        self.last = None;
        self.full = false;
        self.rearm = false;
        paths
    }

    /// Takes the loss marker along with the paths it applies to.
    fn take_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost)
    }

    fn retry_full(&mut self) {
        self.full = true;
        // A failed scan may have stopped before discarding lost history or
        // after recording only part of the tree. Keep the next run fail-closed.
        self.lost = true;
    }
}

fn drain(receiver: &Receiver<notify::Result<Event>>, pending: &mut Pending, scope: &Scope) {
    for _ in 0..QUEUE_SIZE {
        match receiver.try_recv() {
            Ok(event) => pending.record(event, scope, Instant::now()),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        }
    }
}

impl Optimizer {
    /// Run until cancelled. The callback receives each result and can stop the
    /// watch by returning an error. Event loss causes a full rescan; all writes
    /// still pass through the normal optimizer and its safety checks.
    pub fn watch(
        &self,
        config: &OptimizeConfig,
        options: &WatchOptions,
        cancel: &CancellationToken,
        mut emit: impl FnMut(WatchEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        config.validate()?;
        if config.deoptimize
            || options.debounce.is_zero()
            || options.debounce > Duration::from_secs(60)
            || options.full_scan_interval.is_zero()
            || options.full_scan_interval > Duration::from_secs(86400)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "watch requires optimization, a debounce of at most 60 seconds and a full scan interval of at most one day",
            ));
        }
        let scope = Scope::new(config)?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE_SIZE);
        let overflow = Arc::new(AtomicBool::new(false));
        let mut native = watcher(&scope.roots, sender.clone(), Arc::clone(&overflow))?;
        let mut pending = Pending {
            full: true,
            ..Default::default()
        };
        let mut full_interval = options.full_scan_interval;
        let mut next_full = Instant::now() + full_interval;
        let mut retry_at = Instant::now();
        let mut retry_delay = Duration::from_secs(1);
        let mut paused: Option<String> = None;
        while !cancel.is_cancelled() {
            drain(&receiver, &mut pending, &scope);
            let now = Instant::now();
            if overflow.swap(false, Ordering::Relaxed) {
                pending.full = true;
                pending.rearm = true;
                pending.lost = true;
                emit(WatchEvent::Warning(
                    "event queue overflow; scheduling full rescan".into(),
                ))?;
            }
            if now >= next_full {
                pending.full = true;
                pending.rearm = true;
            }
            if pending.ready(now, options.debounce) && now >= retry_at {
                let ready = scope.check_roots().and_then(|()| {
                    if pending.rearm {
                        native = watcher(&scope.roots, sender.clone(), Arc::clone(&overflow))?;
                        pending.rearm = false;
                        // Events between the old and new watcher are unknown.
                        pending.lost = true;
                    }
                    Ok(())
                });
                if let Err(error) = ready {
                    let message = format!("watch roots unavailable: {error}");
                    if paused.as_ref() != Some(&message) {
                        emit(WatchEvent::Paused(message.clone()))?;
                        paused = Some(message);
                    }
                    pending.full = true;
                    pending.rearm = true;
                    retry_at = now + retry_delay;
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(60));
                } else if let Some(reason) = scope
                    .roots
                    .iter()
                    .find_map(|root| pressure(options, &crate::system::resources::sample(root)))
                {
                    if paused.as_deref() != Some(reason) {
                        emit(WatchEvent::Paused(reason.into()))?;
                        paused = Some(reason.into());
                    }
                    retry_at = now + PRESSURE_RETRY;
                } else {
                    if paused.take().is_some() {
                        emit(WatchEvent::Resumed)?;
                    }
                    let full = pending.full;
                    let lost = pending.take_lost();
                    let paths = pending.take_paths(&scope.roots);
                    let mut effective = config.clone();
                    // Native notifications can arrive after this scan starts.
                    // Use them to schedule work without certifying cached stamps.
                    effective.incremental = if lost {
                        IncrementalHints::Lost
                    } else {
                        IncrementalHints::None
                    };
                    effective.paths = paths;
                    match self.optimize(&effective, cancel) {
                        Ok(report) => {
                            let did_work = report.actions.cloned_files > 0
                                || report.actions.compressed_files > 0
                                || report.actions.range_shared_files > 0;
                            emit(WatchEvent::Completed(Box::new(report)))?;
                            if full {
                                full_interval = next_full_interval(
                                    options.full_scan_interval,
                                    full_interval,
                                    did_work,
                                );
                                next_full = Instant::now() + full_interval;
                            }
                            retry_at = Instant::now();
                            retry_delay = Duration::from_secs(1);
                        }
                        Err(error) if cancel.is_cancelled() => {
                            let _ = error;
                            break;
                        }
                        Err(error) => {
                            emit(WatchEvent::Warning(format!(
                                "optimization failed; retrying with full rescan: {error}"
                            )))?;
                            pending.retry_full();
                            retry_at = Instant::now() + retry_delay;
                            retry_delay = (retry_delay * 2).min(Duration::from_secs(60));
                        }
                    }
                }
            }
            std::thread::sleep(POLL);
        }
        drop(native);
        Ok(())
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
