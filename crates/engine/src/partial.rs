//! Execution of bounded range candidates through native compare-and-share.
use crate::portable::{MutationAction, MutationEvent, MutationObserver, MutationOutcome};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
};
use veliqo_core::{
    partial::PartialPlan,
    portable::{Plan, Scan},
};
use veliqo_domain::filesystem::{Deduplication, FileStamp, FilesystemBackend, ShareStop};

#[derive(Debug, Default)]
/// Counters for portable execution outcomes.
pub struct Execution {
    /// Number of files observed.
    pub files: u64,
    /// Read-only candidate bytes, never included in kernel accepted bytes.
    pub planned_bytes: u64,
    /// Logical bytes accepted by the kernel, not physically reclaimed bytes.
    pub shared_bytes: u64,
    /// Skipped items grouped by reason.
    pub skipped: u64,
    /// Number of files that changed after planning.
    pub changed: u64,
    /// Number of execution errors.
    pub errors: u64,
    /// Number of partially completed operations.
    pub partial: u64,
    /// Number of journal operations that failed.
    pub journal_errors: u64,
}

fn validate(
    scan: &Scan,
    whole: &Plan,
    plan: &PartialPlan,
    backend: &impl FilesystemBackend,
) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid partial deduplication plan",
        )
    };
    let whole_files: HashSet<_> = whole.groups.iter().flatten().copied().collect();
    let whole_sources: HashSet<_> = whole
        .groups
        .iter()
        .filter_map(|group| group.first().copied())
        .collect();
    let mut identities = HashMap::new();
    let mut occupied: HashMap<usize, BTreeMap<u64, u64>> = HashMap::new();
    let mut alignments = HashMap::new();
    let mut previous_target = 0;
    for item in &plan.targets {
        let source = scan.files.get(item.source).ok_or_else(invalid)?;
        let target = scan.files.get(item.target).ok_or_else(invalid)?;
        let source_id = source.stamp.id.ok_or_else(invalid)?;
        let target_id = target.stamp.id.ok_or_else(invalid)?;
        if item.source >= item.target
            || item.target < previous_target
            || source_id == target_id
            || source_id.volume != target_id.volume
            || source.path == target.path
            || veliqo_policy::protection::file(&source.path)
            || veliqo_policy::protection::file(&target.path)
            || (whole_files.contains(&item.source) && !whole_sources.contains(&item.source))
            || whole_files.contains(&item.target)
            || item.ranges.is_empty()
            || item.ranges.len() > 8192
        {
            return Err(invalid());
        }
        previous_target = item.target;
        for (id, index) in [(source_id, item.source), (target_id, item.target)] {
            if identities.insert(id, index).is_some_and(|old| old != index) {
                return Err(invalid());
            }
        }
        let mut alignment = |index: usize| -> io::Result<u64> {
            if let Some(value) = alignments.get(&index) {
                return Ok(*value);
            }
            let value = backend
                .dedupe_range_alignment(&scan.files[index].path)?
                .filter(|value| value.is_power_of_two() && *value <= 16 * 1024 * 1024)
                .ok_or_else(invalid)?;
            alignments.insert(index, value);
            Ok(value)
        };
        let unit = alignment(item.source)?;
        if alignment(item.target)? != unit {
            return Err(invalid());
        }
        let intervals = occupied.entry(item.target).or_default();
        let mut end = 0;
        for range in &item.ranges {
            let source_end = range
                .source_offset
                .checked_add(range.length)
                .ok_or_else(invalid)?;
            let target_end = range
                .target_offset
                .checked_add(range.length)
                .ok_or_else(invalid)?;
            if range.length == 0
                || range.target_offset < end
                || source_end > source.stamp.length
                || target_end > target.stamp.length
                || range.source_offset % unit != 0
                || range.target_offset % unit != 0
                || range.length % unit != 0
                || intervals
                    .range(..target_end)
                    .next_back()
                    .is_some_and(|(_, stop)| *stop > range.target_offset)
            {
                return Err(invalid());
            }
            intervals.insert(range.target_offset, target_end);
            end = target_end;
        }
    }
    Ok(())
}

fn refreshed(
    backend: &impl FilesystemBackend,
    path: &std::path::Path,
    old: &FileStamp,
) -> io::Result<FileStamp> {
    let current = backend.stamp_path(path)?;
    if current.id != old.id || current.length != old.length || current.modified != old.modified {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed after sharing",
        ));
    }
    Ok(current)
}

fn record_stop(result: &mut Execution, reason: ShareStop) {
    match reason {
        ShareStop::Different | ShareStop::Changed => result.changed += 1,
        ShareStop::Unsupported | ShareStop::Cancelled => result.skipped += 1,
        ShareStop::ShortResult | ShareStop::Io(_) => result.errors += 1,
    }
}

/// Validate the entire plan before mutation, then journal each source/target pair.
pub fn execute(
    scan: &Scan,
    whole: &Plan,
    plan: &PartialPlan,
    backend: &impl FilesystemBackend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    observer: &mut impl MutationObserver,
) -> io::Result<Execution> {
    validate(scan, whole, plan, backend)?;
    let planned_bytes = plan.targets.iter().fold(0u64, |total, item| {
        item.ranges
            .iter()
            .fold(total, |sum, range| sum.saturating_add(range.length))
    });
    let mut result = Execution {
        planned_bytes,
        ..Execution::default()
    };
    let mut stamps: HashMap<usize, FileStamp> = HashMap::new();
    let mut blocked = HashSet::new();
    let mut counted = HashSet::new();
    for item in &plan.targets {
        if cancelled() {
            break;
        }
        if blocked.contains(&item.source) || blocked.contains(&item.target) {
            result.skipped += 1;
            continue;
        }
        let source = &scan.files[item.source];
        let target = &scan.files[item.target];
        let bytes: u64 = item.ranges.iter().map(|range| range.length).sum();
        if dry_run {
            if counted.insert(item.target) {
                result.files += 1;
            }
            continue;
        }
        let source_stamp = stamps.get(&item.source).unwrap_or(&source.stamp).clone();
        let target_stamp = stamps.get(&item.target).unwrap_or(&target.stamp).clone();
        let event = |outcome| MutationEvent {
            action: MutationAction::Deduplicate,
            source: Some(&source.path),
            target: &target.path,
            bytes,
            outcome,
        };
        if observer.observe(event(MutationOutcome::Started)).is_err() {
            result.journal_errors += 1;
            break;
        }
        let outcome = backend.deduplicate_ranges(
            (&source.path, &source_stamp),
            (&target.path, &target_stamp),
            &item.ranges,
            cancelled,
        );
        let mut shared = 0;
        let settled = match outcome {
            Ok(Deduplication::Shared { bytes: n }) if n == bytes => {
                shared = n;
                MutationOutcome::Completed
            }
            Ok(Deduplication::Partial { bytes: n, reason }) if n > 0 && n <= bytes => {
                shared = n;
                result.partial += 1;
                record_stop(&mut result, reason);
                if matches!(
                    reason,
                    ShareStop::Changed | ShareStop::Io(_) | ShareStop::ShortResult
                ) {
                    blocked.insert(item.source);
                    blocked.insert(item.target);
                }
                MutationOutcome::Failed
            }
            Ok(Deduplication::Different) => {
                result.changed += 1;
                MutationOutcome::Failed
            }
            Ok(Deduplication::Unsupported) => {
                result.skipped += 1;
                MutationOutcome::Failed
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                ) =>
            {
                result.changed += 1;
                blocked.insert(item.source);
                blocked.insert(item.target);
                MutationOutcome::Failed
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                result.skipped += 1;
                MutationOutcome::Failed
            }
            _ => {
                result.errors += 1;
                blocked.insert(item.source);
                blocked.insert(item.target);
                MutationOutcome::Failed
            }
        };
        if shared > 0 {
            result.shared_bytes += shared;
            if counted.insert(item.target) {
                result.files += 1;
            }
            match refreshed(backend, &source.path, &source_stamp)
                .and_then(|s| refreshed(backend, &target.path, &target_stamp).map(|d| (s, d)))
            {
                Ok((s, d)) => {
                    stamps.insert(item.source, s);
                    stamps.insert(item.target, d);
                }
                Err(_) => {
                    result.changed += 1;
                    blocked.insert(item.source);
                    blocked.insert(item.target);
                }
            }
        }
        if observer.observe(event(settled)).is_err() {
            result.journal_errors += 1;
            break;
        }
    }
    Ok(result)
}
