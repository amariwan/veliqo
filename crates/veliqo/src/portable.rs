//! Portable discovery and capability gated execution.
use crate::{CancellationToken, OptimizeConfig, OptimizeReport};
#[cfg(not(target_os = "windows"))]
use std::collections::HashSet;
use std::time::Instant;
use std::{collections::BTreeMap, io, path::PathBuf};
use veliqo_core::{self as core, portable as discovery};
use veliqo_domain::filesystem::{FileId, FilesystemBackend};
use veliqo_domain::{
    JournalAction, JournalOperation, JournalOutcome, JournalRecord,
    progress::{ProgressEvent, ProgressSink},
    report::{ReasonCode, SkipCount},
};
use veliqo_engine::portable::{
    self as execution, MutationAction, MutationEvent, MutationObserver, MutationOutcome,
};
use veliqo_persistence::{JsonlJournal, RunJournal as _, now_unix_ms};
use veliqo_policy::{Evidence, PolicySnapshot};
use veliqo_system::{NativeBackend, free_space, record_free_space, volume_free_space};

/// Load full-hash hints for the scanned identities. A concurrent plan update
/// discards the hints, and the planner checks each live identity again.
fn content_plan_hints(
    index: &veliqo_persistence::ChunkIndex,
    config: &OptimizeConfig,
    scan: &discovery::Scan,
    candidates: &[usize],
) -> io::Result<Option<Vec<Option<[u8; 32]>>>> {
    use veliqo_domain::fingerprint::FileFingerprint;

    let [root] = config.paths.as_slice() else {
        return Ok(None);
    };
    let options = crate::content_plan::Options {
        min_size: config.min_size,
        excludes: config.excludes.clone(),
    };
    let (scope, state) = match crate::content_plan::open_snapshot(index, root, &options) {
        Ok(snapshot) => snapshot,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut hints = Vec::with_capacity(candidates.len());
    for batch in candidates.chunks(1024) {
        let paths: Vec<_> = batch.iter().map(|&i| scan.files[i].path.clone()).collect();
        let Some(snapshot) = index.plan_read_snapshot(scope, &paths)? else {
            return Ok(None);
        };
        if snapshot.revision() != state.revision {
            return Ok(None);
        }
        for &i in batch {
            let file = &scan.files[i];
            let stamp = FileFingerprint::from_stamp(&file.stamp);
            hints.push(
                snapshot
                    .get(&file.path)
                    .flatten()
                    .filter(|member| Some(member.fingerprint) == stamp)
                    .and_then(|member| member.digest),
            );
        }
    }
    if index
        .plan_state(scope)?
        .is_none_or(|current| current.revision != state.revision)
    {
        return Ok(None);
    }
    Ok(hints.iter().any(Option::is_some).then_some(hints))
}

/// Sample each filesystem once, including nested filesystems discovered by
/// scanning. Btrfs subvolumes are grouped by their filesystem UUID.
fn observe_volumes<'a>(
    paths: impl Iterator<Item = (&'a std::path::Path, Option<FileId>)>,
) -> BTreeMap<String, (PathBuf, Option<u64>)> {
    let mut volumes = BTreeMap::new();
    #[cfg(not(target_os = "windows"))]
    let mut devices = HashSet::new();
    for (path, id) in paths {
        let Some(id) = id else { continue };
        // Windows volume serials can collide. Query the volume GUID instead.
        #[cfg(not(target_os = "windows"))]
        if !devices.insert(id.volume) {
            continue;
        }
        #[cfg(target_os = "windows")]
        let _ = id;
        let Ok(volume) = NativeBackend.volume_id(path) else {
            continue;
        };
        volumes
            .entry(volume)
            .or_insert_with(|| (path.to_path_buf(), volume_free_space(path).ok()));
    }
    volumes
}

/// Writes one durable operation record before and after each portable mutation.
struct JournalObserver<'a> {
    journal: &'a JsonlJournal,
}

impl MutationObserver for JournalObserver<'_> {
    fn observe(&mut self, event: MutationEvent<'_>) -> io::Result<()> {
        let operation = JournalOperation {
            action: match event.action {
                MutationAction::Deduplicate => JournalAction::Deduplicate,
            },
            target: event.target.display().to_string(),
            source: event.source.map(|path| path.display().to_string()),
            bytes: event.bytes,
            outcome: match event.outcome {
                MutationOutcome::Started => JournalOutcome::Started,
                MutationOutcome::Completed => JournalOutcome::Completed,
                MutationOutcome::Failed => JournalOutcome::Failed,
            },
            // Portable mutations have no scan identity; recovery treats
            // such records as blocked (fail-closed) rather than guessing.
            identity: None,
            content_hash: None,
        };
        self.journal
            .record(&JournalRecord::operation(now_unix_ms(), operation))
    }
}

pub fn run(
    config: &OptimizeConfig,
    cancel: &CancellationToken,
    progress: &mut impl ProgressSink,
) -> Result<OptimizeReport, io::Error> {
    let start = Instant::now();
    let root = config.paths.first().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "at least one path is required")
    })?;
    let free_before = free_space(root);
    let filesystem = NativeBackend
        .capabilities(root)
        .map(|capabilities| capabilities.filesystem)
        .unwrap_or_default();
    let policy = match &config.policy_path {
        Some(path) => PolicySnapshot::from_file(path)?,
        None => PolicySnapshot::empty(),
    };
    // The index and its SQLite sidecars must never become optimization
    // targets when a caller places them inside a scanned root.
    let index_path = if config.use_cache {
        config
            .index_path
            .clone()
            .or_else(veliqo_persistence::default_index_path)
    } else {
        None
    };
    let mut excludes = config.excludes.clone();
    if let Some(path) = &index_path
        && let Some(name) = path.file_name()
    {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = name.to_os_string();
            name.push(suffix);
            excludes.push(name);
        }
    }
    let mut index_error = false;
    let mut index_recovered = false;
    let index = if let Some(settings) = veliqo_persistence::IndexConfig::for_optimization(config) {
        {
            match veliqo_persistence::ChunkIndex::open(
                &settings,
                core::chunking::Params::default().fingerprint(),
            ) {
                Ok(cache) => {
                    index_recovered = cache.recovered_from().is_some();
                    Some(cache)
                }
                Err(_) => {
                    index_error = true;
                    None
                }
            }
        }
    } else {
        None
    };
    if let Some(index) = &index {
        // Device numbers are reused across remounts; a changed identity
        // discards that volume's rows before any hint is consulted.
        for root in &config.paths {
            if let Ok(stamp) = NativeBackend.stamp_path(root)
                && let Some(id) = stamp.id
                && let Ok(identity) = NativeBackend.volume_id(root)
            {
                let _ = index.observe_volume(id.volume, &identity, root);
            }
        }
        match &config.incremental {
            veliqo_domain::optimization::IncrementalHints::Tracked(changed) => {
                let changes: Vec<veliqo_persistence::Change> = changed
                    .iter()
                    .cloned()
                    .map(veliqo_persistence::Change::Modified)
                    .collect();
                if index.reconcile(&changes).is_err() {
                    index.set_tree_trusted(false);
                }
            }
            veliqo_domain::optimization::IncrementalHints::Lost => {
                if index.discard_tree().is_err() {
                    index.set_tree_trusted(false);
                }
            }
            veliqo_domain::optimization::IncrementalHints::None => {}
        }
    }
    // The tree is always a recording target; it is only consulted while
    // trusted, which `lookup` itself enforces.
    let tree = index
        .as_ref()
        .map(|index| index as &dyn veliqo_domain::fingerprint::TreeCache);
    let scan_start = Instant::now();
    let mut scan = discovery::scan_with_tree(
        &config.paths,
        &excludes,
        config.min_size,
        &NativeBackend,
        &|| cancel.is_cancelled(),
        tree,
    );
    let mut access_ready = index.is_some();
    if let Some(index) = &index {
        #[cfg(not(target_os = "windows"))]
        let mut volumes = HashSet::new();
        for file in &scan.files {
            let Some(id) = file.stamp.id else { continue };
            // Windows volume serials can collide; resolve their GUID per path.
            #[cfg(not(target_os = "windows"))]
            if !volumes.insert(id.volume) {
                continue;
            }
            let result = NativeBackend
                .volume_id(&file.path)
                .and_then(|identity| index.observe_volume(id.volume, &identity, &file.path));
            if result.is_err() {
                access_ready = false;
                index_error = true;
                break;
            }
        }
    }
    let mut performance_error = None;
    let performance_scope = if !config.dry_run {
        index.as_ref().and_then(|index| {
            match veliqo_system::performance::RunScope::capture(
                index,
                &config.paths,
                scan.files.iter().map(|file| file.stamp.id),
            ) {
                Ok(scope) => scope,
                Err(error) => {
                    performance_error = Some(error);
                    None
                }
            }
        })
    } else {
        None
    };
    let now = std::time::SystemTime::now();
    let inputs = scan
        .files
        .iter()
        .map(|file| veliqo_policy::access::AccessInput {
            file: veliqo_domain::fingerprint::FileFingerprint::from_stamp(&file.stamp),
            id: file.stamp.id,
            evidence: veliqo_policy::AccessEvidence::from_stamp(&file.stamp, now),
            history: config.read_histories.get(&file.path),
        });
    let (predictions, prediction_error) =
        veliqo_policy::access::predict_files(inputs, |keys| match (&index, access_ready) {
            (Some(index), true) => index.load_access_profiles(keys),
            _ => Ok(vec![None; keys.len()]),
        });
    index_error |= prediction_error.is_some();
    let prediction_summary = veliqo_policy::access::summarize(&predictions);
    let mut predictions = predictions.into_iter();
    let mut activity_excluded = 0;
    let mut policy_excluded = 0;
    scan.files.retain(|file| {
        let prediction = predictions.next();
        if prediction.is_some_and(|p| p.protect(config.protect_hot_files)) {
            activity_excluded += 1;
            return false;
        }
        let allowed = policy
            .evaluate(&Evidence {
                path: &file.path,
                size_bytes: file.stamp.length,
                is_regular_file: true,
                workload: prediction
                    .map_or(veliqo_policy::WorkloadClass::Unknown, |p| p.workload()),
            })
            .decision
            .allowed;
        if !allowed {
            policy_excluded += 1;
        }
        allowed
    });
    let storage =
        discovery::observe_storage(&scan.files, &NativeBackend, &|| cancel.is_cancelled());
    let volumes = observe_volumes(
        config
            .paths
            .iter()
            .map(|path| {
                (
                    path.as_path(),
                    NativeBackend
                        .stamp_path(path)
                        .ok()
                        .and_then(|stamp| stamp.id),
                )
            })
            .chain(
                scan.files
                    .iter()
                    .map(|file| (file.path.as_path(), file.stamp.id)),
            ),
    );
    let scan_elapsed = scan_start.elapsed();
    progress.report(ProgressEvent::ScanCompleted {
        files: scan.files.len() as u64,
        bytes: scan.logical_bytes,
    });
    let planning = Instant::now();
    let resources = veliqo_system::resources::sample(root);
    let workers = discovery::adaptive_workers(config.threads, &resources, scan.files.len());
    let plan = if config.dedupe && !config.deoptimize {
        let cache = index
            .as_ref()
            .map(|cache| cache as &dyn veliqo_domain::fingerprint::ContentHashCache);
        let budget = core::budget::Budget::new(
            config.efficiency.hash_memory_bytes,
            config.efficiency.hash_read_concurrency,
        )?;
        discovery::plan_bounded_with_hint_provider_and_budget(
            &scan,
            &NativeBackend,
            &|| cancel.is_cancelled(),
            workers,
            cache,
            &|candidates| {
                let index = index.as_ref()?;
                match content_plan_hints(index, config, &scan, candidates) {
                    Ok(hints) => hints,
                    Err(error) => {
                        if config.verbose {
                            eprintln!("warning: content plan unavailable: {error}");
                        }
                        None
                    }
                }
            },
            &budget,
        )?
    } else {
        discovery::Plan::default()
    };
    let mut partial = if config.partial_dedupe {
        let options = core::partial::Options {
            cache: index
                .as_ref()
                .map(|cache| cache as &dyn veliqo_domain::fingerprint::ChunkCache),
            workers,
            now: Some(now),
            resources: core::partial::Resources::from_snapshot(&resources),
            ..Default::default()
        };
        core::partial::plan_with_options(&scan, &plan, &NativeBackend, &options, &|| {
            cancel.is_cancelled()
        })
    } else {
        core::partial::PartialPlan::default()
    };
    if let Some(cache) = &index
        && (cache.prune().is_err() || cache.checkpoint().is_err())
    {
        partial.cache_errors += 1;
    }
    let plan_ms = planning.elapsed().as_millis();
    // Match the native report: every member of a duplicate group counts,
    // including the source that will remain in place.
    let duplicate_files: usize = plan.groups.iter().map(Vec::len).sum();
    progress.report(ProgressEvent::PlanCompleted {
        groups: plan.groups.len() as u64,
        duplicate_files: duplicate_files as u64,
    });
    let executing = Instant::now();
    // Every mutation-capable backend journals its run: a start record before
    // touching files, one operation record per target, and an end record.
    let journal = if config.dry_run {
        JsonlJournal::platform_default()
    } else {
        JsonlJournal::required_default()?
    };
    veliqo_persistence::warn_unfinished(&journal);
    let mut journal_errors = 0u64;
    if !config.dry_run {
        journal
            .record(&JournalRecord::started(now_unix_ms()))
            .map_err(|error| {
                io::Error::new(error.kind(), format!("journal start failed: {error}"))
            })?;
    }
    // APFS mutations use the dedicated engine. Other backends must explicitly
    // implement the descriptor-based portable operation to be eligible here.
    let mut observer = JournalObserver { journal: &journal };
    let result = execution::execute_checked_with_progress_and_observer(
        &scan,
        &plan,
        &NativeBackend,
        config.dry_run,
        &|| cancel.is_cancelled(),
        progress,
        &mut observer,
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let ranges = if result.journal_errors == 0 && config.partial_dedupe {
        veliqo_engine::partial::execute(
            &scan,
            &plan,
            &partial,
            &NativeBackend,
            config.dry_run,
            &|| cancel.is_cancelled(),
            &mut observer,
        )?
    } else {
        veliqo_engine::partial::Execution::default()
    };
    let execute_ms = executing.elapsed().as_millis();
    journal_errors += result.journal_errors + ranges.journal_errors;
    if !config.dry_run && journal_errors == 0 {
        let record = JournalRecord::finished(now_unix_ms(), cancel.is_cancelled(), 0);
        if journal.record(&record).is_err() {
            journal_errors += 1;
        }
    }
    let mut skipped = Vec::new();
    let free_before = record_free_space(free_before, "before run", &mut skipped);
    for (count, reason_code, message) in [
        (scan.unreadable, ReasonCode::IoError, "unreadable paths"),
        (
            plan.hash_errors,
            ReasonCode::ChangedDuringRun,
            "files could not be hashed",
        ),
        (
            result.skipped,
            ReasonCode::Unsupported,
            "native deduplication unavailable",
        ),
        (
            result.conditional,
            ReasonCode::Unsupported,
            "conditional deduplication cannot be verified in dry run",
        ),
        (
            result.changed,
            ReasonCode::ChangedDuringRun,
            "files changed before deduplication",
        ),
        (
            result.io_errors,
            ReasonCode::IoError,
            "native deduplication failed",
        ),
        (
            result.partial_files,
            ReasonCode::Unsupported,
            "some file ranges could not be shared",
        ),
        (
            journal_errors,
            ReasonCode::IoError,
            "run journal write failed",
        ),
        (
            activity_excluded,
            ReasonCode::WorkloadActive,
            "recently active files protected by adaptive profile",
        ),
        (
            policy_excluded,
            ReasonCode::PolicyExcluded,
            "files excluded by policy",
        ),
        (
            partial.read_errors,
            ReasonCode::IoError,
            "files could not be chunked",
        ),
        (
            partial.cache_errors + plan.cache_errors + u64::from(index_error),
            ReasonCode::IoError,
            "fingerprint index unavailable or invalid; fingerprints recomputed",
        ),
        (
            u64::from(index_recovered),
            ReasonCode::IoError,
            "damaged fingerprint index preserved; using a replacement index",
        ),
        (
            partial.unsupported_files,
            ReasonCode::Unsupported,
            "native range sharing unavailable on this filesystem",
        ),
        (
            partial.layout_unknown,
            ReasonCode::Unsupported,
            "target extent layout unavailable or changed; no saving assumed",
        ),
        (
            u64::from(partial.capped),
            ReasonCode::Unsupported,
            "partial discovery limit reached",
        ),
        (
            ranges.skipped,
            ReasonCode::Unsupported,
            "native range sharing unavailable",
        ),
        (
            ranges.changed,
            ReasonCode::ChangedDuringRun,
            "range candidates differed",
        ),
        (
            ranges.errors,
            ReasonCode::IoError,
            "native range sharing failed",
        ),
        (
            ranges.partial,
            ReasonCode::Unsupported,
            "some candidate ranges were not shared",
        ),
    ] {
        if count > 0 {
            skipped.push(SkipCount {
                count,
                reason_code,
                message: message.into(),
            });
        }
    }
    if filesystem == "zfs" {
        skipped.push(SkipCount {
            count: 0,
            reason_code: ReasonCode::Unsupported,
            message: "OpenZFS detected: compression and deduplication are dataset properties; \
                      Veliqo performs no file-level mutation"
                .into(),
        });
    } else if config.compress && !config.deoptimize && !scan.files.is_empty() {
        skipped.push(SkipCount {
            count: scan.files.len() as u64,
            reason_code: ReasonCode::Unsupported,
            message: "transparent compression unavailable in portable mode".into(),
        });
    }
    if config.deoptimize {
        skipped.push(SkipCount {
            count: scan.files.len() as u64,
            reason_code: ReasonCode::Unsupported,
            message: "deoptimization requires a validated native backend (APFS)".into(),
        });
    }
    let free_after = free_space(root);
    let free_after = record_free_space(free_after, "after run", &mut skipped);
    // Volume deltas cannot be attributed to this run. Preserve both observations
    // and leave the legacy attributed savings field at zero.
    let volumes = volumes
        .into_iter()
        .map(|(volume_id, (path, before))| {
            let after = (NativeBackend.volume_id(&path).ok().as_ref() == Some(&volume_id))
                .then(|| volume_free_space(&path).ok())
                .flatten();
            veliqo_domain::report::VolumeSpaceReport {
                volume_id,
                free_before_bytes: before,
                free_after_bytes: after,
            }
        })
        .collect();
    let mut report = core::build_report(core::ReportInput {
        dry_run: config.dry_run,
        interrupted: cancel.is_cancelled(),
        paths: config
            .paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        scan: core::ScanSummary {
            files: scan.regular_files,
            dirs: scan.directories,
            logical_bytes: scan.logical_bytes,
            allocated_bytes: storage.allocated_bytes,
            storage_observed_files: storage.storage_observed_files,
            storage_unknown_files: storage.storage_unknown_files,
            shared_logical_bytes: storage.shared_logical_bytes,
            backing_extent_bytes: storage.backing_extent_bytes,
            unreadable_dirs: scan.unreadable,
            ..Default::default()
        },
        plan: core::PlanSummary {
            duplicate_files,
            groups_and_singles: plan.groups.len(),
        },
        actions: core::ActionSummary {
            // Report predicted actions during a dry run, as the APFS path does.
            cloned_files: if config.dry_run {
                result.simulated_files
            } else {
                result.shared_files
            },
            cloned_bytes: if config.dry_run {
                result.simulated_bytes
            } else {
                result.shared_bytes
            },
            // Shared logical ranges do not prove that physical blocks were freed.
            dedupe_freed_bytes: 0,
            range_shared_files: if config.dry_run { 0 } else { ranges.files },
            range_shared_bytes: ranges.shared_bytes,
            range_planned_bytes: ranges.planned_bytes,
            ..Default::default()
        },
        warnings: Default::default(),
        skipped,
        space: core::SpaceSummary {
            free_before_bytes: free_before,
            free_after_bytes: free_after,
            freed_estimated_bytes: 0,
            volumes,
        },
        duration: core::DurationSummary {
            scan_ms: scan_elapsed.as_millis(),
            scan_ns: scan_elapsed.as_nanos(),
            plan_ms,
            execute_ms,
            total_ms: start.elapsed().as_millis(),
        },
    });
    if let (Some(index), Some(scope)) = (&index, performance_scope)
        && let Err(error) = scope.save(index, &report, prediction_summary)
    {
        performance_error = Some(error);
    }
    if let Some(error) = performance_error {
        report.skipped.push(SkipCount {
            reason_code: ReasonCode::IoError,
            message: format!("performance history unavailable: {error}"),
            count: 1,
        });
    }
    progress.report(ProgressEvent::Finished);
    Ok(OptimizeReport {
        dry_run: config.dry_run,
        inner: report,
    })
}

#[cfg(test)]
#[path = "portable_tests.rs"]
mod tests;
