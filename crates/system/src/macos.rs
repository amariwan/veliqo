//! APFS orchestration using the preserved native runner.
use std::sync::atomic::Ordering;
use std::time::Instant;
use veliqo_apfs::{compress, runner as engine, scan, sys};
use veliqo_core as core;
use veliqo_domain::{
    self as domain,
    filesystem::FilesystemBackend as _,
    optimization::{Algorithm, CancellationToken, OptimizeConfig},
    progress::{ProgressEvent, ProgressSink},
    report::RunReport,
};
use veliqo_persistence as persistence;
use veliqo_persistence::RunJournal as _;
use veliqo_policy as policy;

/// Read matching plan hashes for the current native scan. Missing or changed
/// entries take the ordinary hashing path. A concurrent plan update discards
/// the entire set of hints.
fn content_plan_hints(
    index: &persistence::ChunkIndex,
    config: &OptimizeConfig,
    scan: &scan::Scan,
) -> std::io::Result<Option<Vec<Option<[u8; 32]>>>> {
    use domain::fingerprint::FileFingerprint;
    use std::{fs, io};

    let [root] = config.paths.as_slice() else {
        return Ok(None);
    };
    if !config.dedupe || crate::NativeBackend.is_link(&fs::symlink_metadata(root)?) {
        return Ok(None);
    }
    let root = fs::canonicalize(root)?;
    if !root.is_dir() || index.path().starts_with(&root) {
        return Ok(None);
    }
    let id = crate::NativeBackend
        .stamp_path(&root)?
        .id
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "root identity unavailable"))?;
    let volume = crate::NativeBackend.volume_id(&root)?;
    let scope =
        persistence::PlanScope::for_root(&root, &volume, id, config.min_size, &config.excludes);
    let Some(state) = index.plan_state(scope)? else {
        return Ok(None);
    };
    if crate::events::Checkpoint::from_bytes(&state.checkpoint).is_err() {
        return Ok(None);
    }
    let mut hints = Vec::with_capacity(scan.files.len());
    for files in scan.files.chunks(1024) {
        let paths: Vec<_> = files.iter().map(|file| scan.path(file)).collect();
        let members = index.plan_members_for_paths(scope, &paths)?;
        for (file, member) in files.iter().zip(members) {
            let stamp = FileFingerprint {
                id: domain::filesystem::FileId {
                    volume: u64::from(file.dev),
                    file: u128::from(file.ino),
                },
                length: file.size,
                modified: Some((file.mtime.sec, file.mtime.nsec)),
                change: Some((file.ctime.sec, file.ctime.nsec)),
            };
            hints.push(
                member
                    .filter(|member| member.fingerprint == stamp)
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

fn timestamp(time: sys::Timespec) -> Option<std::time::SystemTime> {
    let nanos = u32::try_from(time.nsec)
        .ok()
        .filter(|n| *n < 1_000_000_000)?;
    let seconds = u64::try_from(time.sec).ok()?;
    Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(seconds, nanos))
}

fn access_input<'a>(
    file: &scan::File,
    path: &std::path::Path,
    config: &'a OptimizeConfig,
    now: std::time::SystemTime,
) -> policy::access::AccessInput<'a> {
    let evidence = policy::AccessEvidence {
        accessed: timestamp(file.atime),
        modified: timestamp(file.mtime),
        changed: timestamp(file.ctime),
        now,
    };
    let id = domain::filesystem::FileId {
        volume: u64::from(file.dev),
        file: u128::from(file.ino),
    };
    let stamp = domain::filesystem::FileStamp {
        id: Some(id),
        length: file.size,
        modified: evidence.modified,
        change: timestamp(file.ctime).map(domain::fingerprint::unix_parts),
    };
    policy::access::AccessInput {
        file: domain::fingerprint::FileFingerprint::from_stamp(&stamp),
        id: Some(id),
        evidence,
        history: config.read_histories.get(path),
    }
}

fn map_algorithm(a: Algorithm) -> compress::Algorithm {
    match a {
        Algorithm::Auto => compress::Algorithm::Auto,
        Algorithm::Lzbitmap => compress::Algorithm::Lzbitmap,
        Algorithm::Lzfse => compress::Algorithm::Lzfse,
        Algorithm::Lzvn => compress::Algorithm::Lzvn,
    }
}

pub fn run(
    config: &OptimizeConfig,
    cancel: &CancellationToken,
    pool: &rayon::ThreadPool,
    progress: &mut impl ProgressSink,
) -> Result<RunReport, std::io::Error> {
    if cancel.is_cancelled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "cancelled",
        ));
    }
    let root = config.paths.first().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "at least one path is required",
        )
    })?;
    let free_before = crate::free_space(root);
    let volume_free_before = crate::volume_free_space(root).ok();
    let t0 = Instant::now();

    let journal = if config.dry_run {
        persistence::JsonlJournal::platform_default()
    } else {
        persistence::JsonlJournal::required_default()?
    };
    persistence::warn_unfinished(&journal);
    let mut journal_errors: Vec<domain::report::SkipReason> = Vec::new();

    let open_for_writing = sys::files_open_for_writing();
    if !config.dry_run && open_for_writing.uninspected > 0 {
        return Err(std::io::Error::other(
            "could not inspect all processes for open files",
        ));
    }
    let index_settings = persistence::IndexConfig::for_optimization(config);
    let mut excludes = config.excludes.clone();
    if let Some(settings) = &index_settings
        && let Some(name) = settings.path.file_name()
    {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = name.to_os_string();
            name.push(suffix);
            excludes.push(name);
        }
    }
    let st = scan::ScanStats::default();
    let scan_start = Instant::now();
    let mut scan = pool.install(|| {
        scan::scan(
            &config.paths,
            &scan::Options {
                exclude: &excludes,
                open_for_writing: &open_for_writing.files,
                min_size: config.min_size.max(1),
                dry_run: config.dry_run,
            },
            &st,
        )
    });
    // Sample each distinct volume before execution, including nested mounts.
    // A changed or unavailable volume identity invalidates the final sample.
    let mut volume_samples = std::collections::BTreeMap::new();
    let mut devices = std::collections::HashSet::new();
    for path in config
        .paths
        .iter()
        .cloned()
        .chain(scan.files.iter().map(|file| scan.path(file)))
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(metadata) = std::fs::symlink_metadata(&path)
            && devices.insert(metadata.dev())
            && let Ok(id) = crate::NativeBackend.volume_id(&path)
        {
            volume_samples.insert(id, (path.clone(), crate::volume_free_space(&path).ok()));
        }
    }
    let now = std::time::SystemTime::now();
    let mut access_error = None;
    let index = index_settings.and_then(|settings| {
        match persistence::ChunkIndex::open(
            &settings,
            core::chunking::Params::default().fingerprint(),
        ) {
            Ok(index) => Some(index),
            Err(error) => {
                access_error = Some(error);
                None
            }
        }
    });
    let mut performance_error = None;
    let performance_scope = if !config.dry_run {
        index.as_ref().and_then(|index| {
            match crate::performance::RunScope::capture(
                index,
                &config.paths,
                scan.files.iter().map(|file| {
                    Some(domain::filesystem::FileId {
                        volume: u64::from(file.dev),
                        file: u128::from(file.ino),
                    })
                }),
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
    if let Some(index) = &index {
        let mut volumes = std::collections::HashSet::new();
        for file in &scan.files {
            if volumes.insert(u64::from(file.dev)) {
                let path = scan.path(file);
                let result = crate::NativeBackend.volume_id(&path).and_then(|identity| {
                    index.observe_volume(u64::from(file.dev), &identity, &path)
                });
                if let Err(error) = result {
                    access_error = Some(error);
                    break;
                }
            }
        }
    }
    let inputs = scan
        .files
        .iter()
        .map(|file| access_input(file, &scan.path(file), config, now));
    let (predictions, prediction_error) =
        policy::access::predict_files(inputs, |keys| match (&index, &access_error) {
            (Some(index), None) => index.load_access_profiles(keys),
            _ => Ok(vec![None; keys.len()]),
        });
    if prediction_error.is_some() {
        access_error = prediction_error;
    }
    let prediction_summary = policy::access::summarize(&predictions);
    let before_activity = scan.files.len();
    let mut predictions = predictions.into_iter();
    let mut allowed_predictions = Vec::new();
    scan.files.retain(|_| {
        let prediction = predictions.next();
        let allowed = prediction.is_some_and(|p| !p.protect(config.protect_hot_files));
        if let Some(prediction) = prediction.filter(|_| allowed) {
            allowed_predictions.push(prediction);
        }
        allowed
    });
    let activity_excluded = before_activity - scan.files.len();
    let before_policy = scan.files.len();
    if let Some(path) = &config.policy_path {
        let policy = policy::PolicySnapshot::from_file(path)?;
        let allowed: Vec<bool> = scan
            .files
            .iter()
            .zip(allowed_predictions.iter())
            .map(|(file, prediction)| {
                let path = scan.path(file);
                policy
                    .evaluate(&policy::Evidence {
                        path: &path,
                        size_bytes: file.size,
                        is_regular_file: true,
                        workload: prediction.workload(),
                    })
                    .decision
                    .allowed
            })
            .collect();
        allowed_predictions = allowed_predictions
            .into_iter()
            .zip(&allowed)
            .filter_map(|(prediction, allowed)| allowed.then_some(prediction))
            .collect();
        let mut allowed = allowed.into_iter();
        scan.files.retain(|_| allowed.next().unwrap_or(false));
    }
    let scan_elapsed = scan_start.elapsed();
    progress.report(ProgressEvent::ScanCompleted {
        files: scan.files.len() as u64,
        bytes: scan
            .files
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.size)),
    });

    let opts = engine::Options {
        dry_run: config.dry_run,
        dedupe: config.dedupe,
        compress: config.compress,
        decompress: config.deoptimize,
        min_size: config.min_size,
        verbose: config.verbose,
        compression: compress::Settings {
            algorithm: map_algorithm(config.algorithm),
            dry_run: config.dry_run,
            min_saving: config.min_saving_percent / 100.0,
            max_read_overhead_percent: Some(config.max_read_overhead_percent.unwrap_or(5.0)),
            durable: config.durable,
        },
    };

    let cache_path = if config.use_cache {
        persistence::default_cache_path()
    } else {
        None
    };
    let settings = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            env!("CARGO_PKG_VERSION"),
            opts.compression.algorithm as u8,
            opts.compression.min_saving.to_bits(),
        )
            .hash(&mut h);
        h.finish()
    };
    let fingerprint_path = cache_path
        .as_ref()
        .map(|path| path.with_file_name("fingerprints-v1"));
    let mut fingerprint_error = None;
    let fingerprints = if config.dedupe && fingerprint_path.is_some() {
        match persistence::FingerprintIndex::load(fingerprint_path) {
            Ok(index) => Some(index),
            Err(error) => {
                fingerprint_error = Some(error);
                None
            }
        }
    } else {
        None
    };
    let incompressible = persistence::IncompressibleCache::load(cache_path, settings);
    let now_ms = persistence::now_unix_ms();
    let recent = if !config.deoptimize
        && (config.compress || config.dedupe)
        && config.efficiency.cooldown_seconds > 0
    {
        let targets = scan
            .files
            .iter()
            .map(|file| scan.path(file).display().to_string())
            .collect();
        journal
            .recent_mutations(&targets, now_ms, config.efficiency.cooldown_seconds)
            .map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("cannot read optimization cooldown history: {error}"),
                )
            })?
    } else {
        std::collections::HashMap::new()
    };
    let resources = crate::resources::sample(root);
    let mut runner = engine::Runner::new(&scan, &opts, incompressible)
        .with_journal(&journal)
        .with_access_predictions(allowed_predictions)?
        .with_efficiency(config.efficiency.clone(), &resources, recent, now_ms);
    if let Some(index) = &index {
        match content_plan_hints(index, config, &scan) {
            Ok(Some(hints)) => runner = runner.with_content_plan_hints(hints),
            Ok(None) => {}
            Err(error) if config.verbose => eprintln!("warning: content plan unavailable: {error}"),
            Err(_) => {}
        }
    }
    if let Some(index) = fingerprints {
        runner = runner.with_fingerprints(index);
    }
    let t1 = Instant::now();
    let plan = pool.install(|| runner.plan());
    progress.report(ProgressEvent::PlanCompleted {
        groups: plan.groups.len() as u64,
        duplicate_files: plan.duplicates as u64,
    });
    let plan_ms = t1.elapsed().as_millis();
    let t2 = Instant::now();
    if !config.dry_run {
        journal
            .record(&domain::JournalRecord::started(persistence::now_unix_ms()))
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("journal start failed: {error}"))
            })?;
    }
    pool.install(|| runner.execute_with_cancel(&plan, &|| cancel.is_cancelled()));
    let execute_ms = t2.elapsed().as_millis();
    let journal_failed = runner.journal_failed();
    let finish = runner.finish();
    let s = finish.stats;
    if config.verbose {
        eprintln!(
            "reused {} full file hashes",
            s.hashed.fingerprint_hits.load(Ordering::Relaxed)
        );
    }
    if !config.dry_run && !journal_failed {
        let mut record = domain::JournalRecord::finished(
            persistence::now_unix_ms(),
            domain::interrupted() || cancel.is_cancelled(),
            s.freed(),
        );
        record.allocation = Some(domain::JournalAllocation {
            root: root.display().to_string(),
            free_before_bytes: volume_free_before,
            free_after_bytes: crate::volume_free_space(root).ok(),
            submitted_payload_bytes: Some(s.submitted_payload.load(Ordering::Relaxed)),
        });
        if let Err(error) = journal.record(&record) {
            journal_errors.push(journal_error("finish", &error));
        }
    }

    let mut skipped: Vec<(u64, domain::report::SkipReason)> = match s.skipped.lock() {
        Ok(guard) => guard.iter().map(|(k, v)| (*v, k.clone())).collect(),
        Err(poisoned) => poisoned
            .into_inner()
            .iter()
            .map(|(k, v)| (*v, k.clone()))
            .collect(),
    };
    if let Some(err) = finish.cache_save_error {
        skipped.push((
            1,
            domain::report::SkipReason::new(
                domain::report::ReasonCode::IoError,
                format!("cache operation failed: {err}"),
            ),
        ));
    }
    if let Some(err) = fingerprint_error {
        skipped.push((
            1,
            domain::report::SkipReason::new(
                domain::report::ReasonCode::IoError,
                format!("fingerprint index unavailable; used full hashing: {err}"),
            ),
        ));
    }
    if let Some(error) = access_error {
        skipped.push((
            1,
            domain::report::SkipReason::new(
                domain::report::ReasonCode::IoError,
                format!("access profiles unavailable; used metadata: {error}"),
            ),
        ));
    }
    skipped.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.message.cmp(&b.1.message)));
    let free_after = crate::free_space(root);
    let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);

    let mut skipped_counts: Vec<domain::report::SkipCount> = Vec::new();
    if activity_excluded > 0 {
        skipped_counts.push(domain::report::SkipCount {
            reason_code: domain::report::ReasonCode::WorkloadActive,
            message: "recently active files protected by adaptive profile".into(),
            count: activity_excluded as u64,
        });
    }
    let policy_excluded = (before_policy - scan.files.len()) as u64;
    if policy_excluded > 0 {
        skipped_counts.push(domain::report::SkipCount {
            reason_code: domain::report::ReasonCode::PolicyExcluded,
            message: "files excluded by policy".into(),
            count: policy_excluded,
        });
    }
    let scan_skips = [
        (
            get(&st.unreadable_dirs),
            domain::report::ReasonCode::UnreadableDirectory,
            "unreadable directories",
        ),
        (
            get(&st.skipped_files),
            domain::report::ReasonCode::ProtectedFile,
            "hard links, files of other users or with protective flags",
        ),
        (
            get(&st.skipped_open),
            domain::report::ReasonCode::OpenOrMappedForWriting,
            "files open or mapped for writing",
        ),
    ];
    for (count, reason_code, message) in scan_skips {
        if count > 0 {
            skipped_counts.push(domain::report::SkipCount {
                reason_code,
                message: message.to_string(),
                count,
            });
        }
    }
    skipped_counts.extend(skipped.iter().map(|(n, reason)| domain::report::SkipCount {
        reason_code: reason.reason_code,
        message: reason.message.clone(),
        count: *n,
    }));
    skipped_counts.extend(
        journal_errors
            .into_iter()
            .map(|reason| domain::report::SkipCount {
                reason_code: reason.reason_code,
                message: reason.message,
                count: 1,
            }),
    );

    let free_before = crate::record_free_space(free_before, "before run", &mut skipped_counts);
    let free_after = crate::record_free_space(free_after, "after run", &mut skipped_counts);

    let mut report = core::build_report(core::ReportInput {
        dry_run: config.dry_run,
        interrupted: domain::interrupted() || cancel.is_cancelled(),
        paths: config
            .paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        scan: core::ScanSummary {
            files: get(&st.regular_files),
            dirs: get(&st.dirs),
            logical_bytes: get(&st.logical_bytes),
            allocated_bytes: get(&st.allocated_bytes),
            unshared_bytes: get(&st.unshared_bytes),
            unreadable_dirs: get(&st.unreadable_dirs),
            skipped_protected_files: get(&st.skipped_files),
            skipped_open_for_writing: get(&st.skipped_open),
            ..Default::default()
        },
        plan: core::PlanSummary {
            duplicate_files: plan.duplicates,
            groups_and_singles: plan.units(),
        },
        actions: core::ActionSummary {
            cloned_files: get(&s.cloned_files),
            cloned_bytes: get(&s.cloned_bytes),
            dedupe_freed_bytes: get(&s.dedupe_freed),
            range_shared_files: 0,
            range_shared_bytes: 0,
            range_planned_bytes: 0,
            compressed_files: get(&s.compressed_files),
            compressed_before_bytes: get(&s.compressed_before),
            compressed_after_bytes: get(&s.compressed_after),
            incompressible_files: get(&s.incompressible_files),
            incompressible_bytes: get(&s.incompressible_bytes),
            deoptimized_files: get(&s.deoptimized_files),
            deoptimized_before_bytes: get(&s.deoptimized_before),
            deoptimized_after_bytes: get(&s.deoptimized_after),
        },
        warnings: core::WarningSummary {
            kept_changed_files: get(&s.kept_changed),
            still_shared_files: get(&s.still_shared_files),
            still_shared_bytes: get(&s.still_shared),
            partial_groups: get(&s.partial_groups),
        },
        skipped: skipped_counts,
        space: core::SpaceSummary {
            free_before_bytes: free_before,
            free_after_bytes: free_after,
            freed_estimated_bytes: s.freed(),
            volumes: volume_samples
                .into_iter()
                .map(|(volume_id, (path, free_before_bytes))| {
                    let free_after_bytes = (crate::NativeBackend.volume_id(&path).ok().as_ref()
                        == Some(&volume_id))
                    .then(|| crate::volume_free_space(&path).ok())
                    .flatten();
                    domain::report::VolumeSpaceReport {
                        volume_id,
                        free_before_bytes,
                        free_after_bytes,
                    }
                })
                .collect(),
        },
        duration: core::DurationSummary {
            scan_ms: scan_elapsed.as_millis(),
            scan_ns: scan_elapsed.as_nanos(),
            plan_ms,
            execute_ms,
            total_ms: t0.elapsed().as_millis(),
        },
    });

    report.efficiency.cooldown_skips = get(&s.cooldown_skips);
    report.efficiency.payload_budget_skips = get(&s.payload_budget_skips);
    if !config.dry_run {
        report.efficiency.submitted_payload_bytes = Some(get(&s.submitted_payload));
        report.efficiency.optimized_logical_bytes = Some(get(&s.optimized_logical_bytes));
        let materialization_cost =
            get(&s.deoptimized_after).saturating_sub(get(&s.deoptimized_before));
        report.efficiency.accounted_reduction_bytes =
            Some(s.freed().saturating_sub(materialization_cost));
    }
    if let (Some(index), Some(scope)) = (&index, performance_scope)
        && let Err(error) = scope.save(index, &report, prediction_summary)
    {
        performance_error = Some(error);
    }
    if let Some(error) = performance_error {
        report.skipped.push(domain::report::SkipCount {
            reason_code: domain::report::ReasonCode::IoError,
            message: format!("performance history unavailable: {error}"),
            count: 1,
        });
    }
    progress.report(ProgressEvent::Finished);
    Ok(report)
}

fn journal_error(phase: &str, error: &std::io::Error) -> domain::report::SkipReason {
    domain::report::SkipReason::new(
        domain::report::ReasonCode::IoError,
        format!("journal {phase} failed: {error}"),
    )
}
