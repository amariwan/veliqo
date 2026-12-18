//! Capability-gated portable execution. Unsupported filesystems stay read-only.
use std::{collections::HashSet, fmt};
use veliqo_core::portable::{Plan, Scan};
use veliqo_domain::filesystem::{Deduplication, FilesystemBackend, Support};
use veliqo_domain::progress::{NoProgress, ProgressEvent, ProgressSink};

/// Typed result of one planned deduplication target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The target now shares all of its blocks with the source.
    Shared {
        #[doc = "Number of bytes represented by this observation or outcome."]
        bytes: u64,
    },
    /// A dry run predicts that the backend can share the target's blocks.
    Simulated {
        #[doc = "Number of bytes represented by this observation or outcome."]
        bytes: u64,
    },
    /// Only some ranges were shared.
    Partial {
        #[doc = "Number of bytes represented by this observation or outcome."]
        bytes: u64,
    },
    /// The files have equal length but different content.
    Different,
    /// The backend or kernel does not support the operation.
    Unsupported,
    /// A dry run cannot establish whether a conditional operation would succeed.
    Conditional,
    /// The file changed before or during the operation.
    Changed,
    /// An I/O error occurred.
    IoError,
}

/// Counters derived from per-target [`Outcome`]s.
#[derive(Debug, Default)]
pub struct Execution {
    /// Number of files shared by the backend.
    pub shared_files: u64,
    /// Shared, in bytes.
    pub shared_bytes: u64,
    /// Number of files handled in simulation.
    pub simulated_files: u64,
    /// Simulated, in bytes.
    pub simulated_bytes: u64,
    /// Skipped items grouped by reason.
    pub skipped: u64,
    /// Number of results requiring conditional handling.
    pub conditional: u64,
    /// Number of files that changed after planning.
    pub changed: u64,
    /// Number of filesystem I/O failures.
    pub io_errors: u64,
    /// Number of files with partial progress.
    pub partial_files: u64,
    /// Operation records an observer could not write.
    pub journal_errors: u64,
}

/// A mutation that an observer may record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationAction {
    /// Attempt to share matching file contents.
    Deduplicate,
}

/// Whether a mutation is about to run or has settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationOutcome {
    /// Work has started.
    Started,
    /// Work completed.
    Completed,
    /// Work failed.
    Failed,
}

/// One mutation observation, reported before and after the operation.
#[derive(Debug, Clone, Copy)]
pub struct MutationEvent<'a> {
    /// Requested mutation.
    pub action: MutationAction,
    /// Source path for a sharing operation, if applicable.
    pub source: Option<&'a std::path::Path>,
    /// Path targeted by the operation.
    pub target: &'a std::path::Path,
    /// Number of bytes targeted by the mutation.
    pub bytes: u64,
    /// Result returned by the backend.
    pub outcome: MutationOutcome,
}

/// Receives durable-operation events. Observers must not mutate files.
pub trait MutationObserver {
    /// Record the supplied observation.
    fn observe(&mut self, event: MutationEvent<'_>) -> std::io::Result<()>;
}

/// An observer that keeps nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoObserver;

impl MutationObserver for NoObserver {
    fn observe(&mut self, _: MutationEvent<'_>) -> std::io::Result<()> {
        Ok(())
    }
}

/// A malformed plan is rejected before any filesystem operation is attempted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidPlan {
    /// A sharing group has fewer than two members.
    GroupTooSmall {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
    },
    /// A proposed member is outside the scan.
    UnknownFile {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// The same file appears more than once.
    RepeatedFile {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// Whole file sharing requires equal lengths.
    DifferentLengths {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
    },
    /// Mandatory protection excludes this file.
    ProtectedFile {
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
}

impl fmt::Display for InvalidPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GroupTooSmall { group } => {
                write!(formatter, "group {group} has fewer than two files")
            }
            Self::UnknownFile { group, index } => {
                write!(formatter, "group {group} references unknown file {index}")
            }
            Self::RepeatedFile { group, index } => {
                write!(formatter, "group {group} repeats file {index} or its path")
            }
            Self::DifferentLengths { group } => write!(
                formatter,
                "group {group} contains files of different lengths"
            ),
            Self::ProtectedFile { index } => write!(formatter, "file {index} is protected"),
        }
    }
}

impl std::error::Error for InvalidPlan {}

fn validate_plan(scan: &Scan, plan: &Plan) -> Result<(), InvalidPlan> {
    let mut indices = HashSet::new();
    let mut paths = HashSet::new();
    for (group_index, group) in plan.groups.iter().enumerate() {
        if group.len() < 2 {
            return Err(InvalidPlan::GroupTooSmall { group: group_index });
        }
        let mut length = None;
        for &index in group {
            let file = scan.files.get(index).ok_or(InvalidPlan::UnknownFile {
                group: group_index,
                index,
            })?;
            if veliqo_policy::protection::file(&file.path) {
                return Err(InvalidPlan::ProtectedFile { index });
            }
            if !indices.insert(index) || !paths.insert(&file.path) {
                return Err(InvalidPlan::RepeatedFile {
                    group: group_index,
                    index,
                });
            }
            if length.is_some_and(|expected| expected != file.stamp.length) {
                return Err(InvalidPlan::DifferentLengths { group: group_index });
            }
            length = Some(file.stamp.length);
        }
    }
    Ok(())
}

impl Execution {
    /// Records one outcome, keeping the counters consistent.
    pub fn record(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Shared { bytes } => {
                self.shared_files += 1;
                self.shared_bytes = self.shared_bytes.saturating_add(bytes);
            }
            Outcome::Simulated { bytes } => {
                self.simulated_files += 1;
                self.simulated_bytes = self.simulated_bytes.saturating_add(bytes);
            }
            Outcome::Partial { bytes } => {
                self.shared_files += 1;
                self.shared_bytes = self.shared_bytes.saturating_add(bytes);
                self.partial_files += 1;
            }
            Outcome::Different | Outcome::Changed => self.changed += 1,
            Outcome::Unsupported => self.skipped += 1,
            Outcome::Conditional => self.conditional += 1,
            Outcome::IoError => self.io_errors += 1,
        }
    }
}

/// Validates the complete plan before executing it and reporting progress.
pub fn execute_checked_with_progress(
    scan: &Scan,
    plan: &Plan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    progress: &mut impl ProgressSink,
) -> Result<Execution, InvalidPlan> {
    execute_checked_with_progress_and_observer(
        scan,
        plan,
        backend,
        dry_run,
        cancelled,
        progress,
        &mut NoObserver,
    )
}

/// Validates the plan, then executes it while reporting every mutation to
/// `observer` before and after it runs.
///
/// A failed start record prevents mutation. A failed settlement stops further
/// mutations, leaving the unfinished operation available for recovery.
pub fn execute_checked_with_progress_and_observer(
    scan: &Scan,
    plan: &Plan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    progress: &mut impl ProgressSink,
    observer: &mut impl MutationObserver,
) -> Result<Execution, InvalidPlan> {
    validate_plan(scan, plan)?;
    Ok(execute_validated(
        scan, plan, backend, dry_run, cancelled, progress, observer,
    ))
}

fn execute_validated(
    scan: &Scan,
    plan: &Plan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    progress: &mut impl ProgressSink,
    observer: &mut impl MutationObserver,
) -> Execution {
    let mut result = Execution::default();
    let total: u64 = plan
        .groups
        .iter()
        .map(|group| group.len().saturating_sub(1) as u64)
        .sum();
    let mut completed: u64 = 0;
    for group in &plan.groups {
        let Some((&first, targets)) = group.split_first() else {
            continue;
        };
        let Some(source) = scan.files.get(first) else {
            continue;
        };
        for &index in targets {
            if cancelled() {
                return result;
            }
            let Some(target) = scan.files.get(index) else {
                continue;
            };
            let event = |outcome| MutationEvent {
                action: MutationAction::Deduplicate,
                source: Some(&source.path),
                target: &target.path,
                bytes: target.stamp.length,
                outcome,
            };
            if !dry_run && observer.observe(event(MutationOutcome::Started)).is_err() {
                result.journal_errors += 1;
                return result;
            }
            let outcome = execute_one(scan, source, target, backend, dry_run);
            if !dry_run {
                let settled = match outcome {
                    Outcome::Changed | Outcome::IoError => MutationOutcome::Failed,
                    _ => MutationOutcome::Completed,
                };
                if observer.observe(event(settled)).is_err() {
                    result.journal_errors += 1;
                    result.record(outcome);
                    return result;
                }
            }
            result.record(outcome);
            completed += 1;
            progress.report(ProgressEvent::ExecutionProgress { completed, total });
        }
    }
    result
}

/// Executes `plan`, reporting progress for every processed target.
/// Invalid plans fail closed and are counted as an I/O error. Use
/// [`execute_checked_with_progress`] to obtain the validation error directly.
pub fn execute_with_progress(
    scan: &Scan,
    plan: &Plan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    progress: &mut impl ProgressSink,
) -> Execution {
    match execute_checked_with_progress(scan, plan, backend, dry_run, cancelled, progress) {
        Ok(result) => result,
        Err(_) => Execution {
            io_errors: 1,
            ..Execution::default()
        },
    }
}

fn execute_one(
    _scan: &Scan,
    source: &veliqo_core::portable::FileEntry,
    target: &veliqo_core::portable::FileEntry,
    backend: &impl FilesystemBackend,
    dry_run: bool,
) -> Outcome {
    if !backend.supports_direct_deduplication() {
        return Outcome::Unsupported;
    }
    let support = match backend.capabilities(&target.path) {
        Ok(capabilities) => capabilities.deduplication,
        Err(_) => return Outcome::IoError,
    };
    if support == Support::Unsupported {
        return Outcome::Unsupported;
    }
    if dry_run {
        return if support == Support::Conditional {
            // A non-mutating query cannot establish whether the kernel will accept it.
            Outcome::Conditional
        } else {
            Outcome::Simulated {
                bytes: target.stamp.length,
            }
        };
    }
    match backend.deduplicate((&source.path, &source.stamp), (&target.path, &target.stamp)) {
        Ok(Deduplication::Partial { bytes, .. }) => Outcome::Partial { bytes },
        Ok(Deduplication::Shared { bytes }) if bytes < target.stamp.length => {
            Outcome::Partial { bytes }
        }
        Ok(Deduplication::Shared { bytes }) => Outcome::Shared { bytes },
        Ok(Deduplication::Different) => Outcome::Different,
        Ok(Deduplication::Unsupported) => Outcome::Unsupported,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::InvalidData | std::io::ErrorKind::NotFound
            ) =>
        {
            Outcome::Changed
        }
        Err(_) => Outcome::IoError,
    }
}

/// Executes `plan` without progress reporting.
pub fn execute(
    scan: &Scan,
    plan: &Plan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
) -> Execution {
    execute_with_progress(scan, plan, backend, dry_run, cancelled, &mut NoProgress)
}

#[cfg(test)]
#[path = "portable_tests.rs"]
mod tests;
