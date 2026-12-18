use super::*;

#[test]
fn payload_reservations_are_bounded_across_workers() {
    let used = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..16 {
            scope.spawn(|| {
                for _ in 0..100 {
                    reserve_payload(&used, 7, 1000);
                }
            });
        }
    });
    assert_eq!(used.load(Ordering::Relaxed), 994);
    assert!(!reserve_payload(&used, u64::MAX, u64::MAX));
    assert!(!reserve_payload(&used, 7, 1000));
}

#[test]
fn loom_explores_payload_reservations() {
    loom::model(|| {
        use loom::sync::Arc;
        use loom::sync::atomic::{AtomicU64, Ordering};
        use loom::thread;

        let used = Arc::new(AtomicU64::new(0));
        let reserve = |used: Arc<AtomicU64>| {
            reserve_with(
                || used.load(Ordering::Relaxed),
                |current, next| {
                    used.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                },
                2,
                3,
            )
        };
        let first = Arc::clone(&used);
        let second = Arc::clone(&used);
        let a = thread::spawn(move || reserve(first));
        let b = thread::spawn(move || reserve(second));
        let accepted = usize::from(a.join().unwrap()) + usize::from(b.join().unwrap());
        assert_eq!(accepted, 1);
        assert_eq!(used.load(Ordering::Relaxed), 2);
    });
}

struct FaultJournal {
    calls: std::sync::atomic::AtomicUsize,
    fail_at: usize,
}

impl RunJournal for FaultJournal {
    fn record(&self, _: &JournalRecord) -> io::Result<()> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        if call == self.fail_at {
            Err(io::Error::other("injected journal failure"))
        } else {
            Ok(())
        }
    }

    fn scan(&self) -> io::Result<veliqo_persistence::JournalScan> {
        Ok(Default::default())
    }
}

#[test]
fn journal_failures_stop_native_mutations() {
    let scan = Scan {
        dirs: vec![],
        files: vec![],
    };
    let opts = Options {
        dry_run: false,
        dedupe: true,
        compress: true,
        decompress: false,
        min_size: 1,
        verbose: false,
        compression: Settings {
            algorithm: Algorithm::Auto,
            dry_run: false,
            min_saving: 0.1,
            durable: true,
            max_read_overhead_percent: None,
        },
    };
    for fail_at in [1, 2] {
        let journal = FaultJournal {
            calls: 0.into(),
            fail_at,
        };
        let runner =
            Runner::new(&scan, &opts, Incompressible::load(None, 0)).with_journal(&journal);
        let changes = std::sync::atomic::AtomicUsize::new(0);
        let change = || {
            changes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        };
        let result = runner.mutate_with_identity(
            JournalAction::Compress,
            Path::new("/fixture"),
            1,
            OpContext::default(),
            change,
        );
        assert_eq!(result.is_ok(), fail_at == 2);
        assert!(runner.journal_failed());
        assert!(
            runner
                .mutate_with_identity(
                    JournalAction::Compress,
                    Path::new("/fixture"),
                    1,
                    OpContext::default(),
                    change
                )
                .is_err()
        );
        assert_eq!(changes.load(Ordering::Relaxed), usize::from(fail_at == 2));
    }
    let runner = Runner::new(&scan, &opts, Incompressible::load(None, 0));
    let empty = Plan::default();
    assert_eq!(
        runner.execute_checked_with_cancel(&empty, &|| false),
        Err(InvalidPlan::JournalRequired)
    );
}

#[test]
fn mutations_record_the_target_identity_for_recovery() {
    let dir = tempdir();
    let journal = veliqo_persistence::JsonlJournal::new(Some(dir.join("runs.jsonl")));
    let scan = Scan {
        dirs: vec![],
        files: vec![],
    };
    let opts = Options {
        dry_run: false,
        dedupe: true,
        compress: true,
        decompress: false,
        min_size: 1,
        verbose: false,
        compression: Settings {
            algorithm: Algorithm::Auto,
            dry_run: false,
            min_saving: 0.1,
            durable: true,
            max_read_overhead_percent: None,
        },
    };
    let runner = Runner::new(&scan, &opts, Incompressible::load(None, 0)).with_journal(&journal);
    let identity = JournalIdentity {
        dev: 7,
        ino: 42,
        size: 4096,
        ctime_sec: 10,
        ctime_nsec: 11,
        mtime_sec: 12,
        mtime_nsec: 13,
        generation: 3,
    };
    runner
        .mutate_with_identity(
            JournalAction::Compress,
            Path::new("/fixture"),
            4096,
            OpContext {
                identity: Some(identity),
                source: Some("/fixture-source".into()),
                content_hash: Some("ab".repeat(32)),
            },
            || Ok(()),
        )
        .unwrap();

    let scan_result = journal.scan().unwrap();
    assert_eq!(scan_result.records.len(), 2);
    for record in &scan_result.records {
        let operation = record.operation.as_ref().unwrap();
        assert_eq!(operation.identity, Some(identity));
        assert_eq!(operation.source.as_deref(), Some("/fixture-source"));
        assert_eq!(
            operation.content_hash.as_deref(),
            Some("ab".repeat(32).as_str())
        );
    }
    assert_eq!(
        scan_result.records[0].operation.as_ref().unwrap().state(),
        veliqo_domain::OpState::Running
    );
    assert_eq!(
        scan_result.records[1].operation.as_ref().unwrap().state(),
        veliqo_domain::OpState::Completed
    );
    // Completed settles the operation: nothing left in flight.
    assert!(scan_result.in_flight().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn shared_threshold_is_safe_for_large_allocations() {
    assert!(!exceeds_shared_threshold(10, 100));
    assert!(exceeds_shared_threshold(11, 100));
    assert!(exceeds_shared_threshold(u64::MAX, u64::MAX));
}

fn tempdir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-engine-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}
fn text(len: usize, seed: u64) -> Vec<u8> {
    let words: [&[u8]; 6] = [
        b"alpha ",
        b"beta ",
        b"gamma ",
        b"return ",
        b"import os
",
        b"x = 1
",
    ];
    let mut state = seed | 1;
    let mut result = Vec::with_capacity(len + 16);
    while result.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        result.extend_from_slice(words[(state % 6) as usize]);
    }
    result.truncate(len);
    result
}
use crate::compress::{Algorithm, Settings};
use std::collections::HashSet;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

const MIB: u64 = 1 << 20;
const SHARED: u64 = 64 << 10;

/// A directory `root` with the file `a`, which shares its last 64 KiB with a file outside
/// `root`, and if `duplicate`, the file `b` with the same content as `a` but its own blocks.
fn partly_shared(duplicate: bool) -> PathBuf {
    let base = std::fs::canonicalize(tempdir()).unwrap();
    let root = base.join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(base.join("outside"), text(MIB as usize, 1)).unwrap();
    let src = sys::open(&base.join("outside"), libc::O_RDONLY).unwrap();
    let dir = sys::open(&root, libc::O_RDONLY | libc::O_DIRECTORY).unwrap();
    sys::fclonefileat(src.as_raw_fd(), dir.as_raw_fd(), c"a").unwrap();
    let a = std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("a"))
        .unwrap();
    a.write_all_at(&text((MIB - SHARED) as usize, 2), 0)
        .unwrap();
    a.sync_all().unwrap();
    let attrs = sys::file_attrs(&root.join("a")).unwrap();
    assert_eq!((attrs.alloc, attrs.private_size), (MIB, MIB - SHARED));
    if duplicate {
        std::fs::write(root.join("b"), std::fs::read(root.join("a")).unwrap()).unwrap();
    }
    root
}

fn run(root: PathBuf) -> (Plan, Stats) {
    let journal = veliqo_persistence::JsonlJournal::new(Some(root.with_extension("jsonl")));
    let scan = crate::scan::scan(
        &[root],
        &crate::scan::Options {
            exclude: &[],
            open_for_writing: &HashSet::new(),
            min_size: 1,
            dry_run: false,
        },
        &crate::scan::ScanStats::default(),
    );
    let opts = Options {
        dry_run: false,
        dedupe: true,
        compress: true,
        decompress: false,
        min_size: 1,
        verbose: true,
        compression: Settings {
            // Sharing tests need a deterministic codec independent of host timing.
            algorithm: Algorithm::Lzfse,
            dry_run: false,
            min_saving: 0.1,
            durable: false,
            max_read_overhead_percent: None,
        },
    };
    let runner = Runner::new(&scan, &opts, Incompressible::load(None, 0)).with_journal(&journal);
    let plan = runner.plan();
    runner.execute(&plan);
    (plan, runner.finish().stats)
}

fn get(a: &AtomicU64) -> u64 {
    a.load(Ordering::Relaxed)
}

#[test]
fn a_compressed_file_frees_only_the_blocks_it_does_not_share() {
    let (plan, s) = run(partly_shared(false));

    assert_eq!((plan.groups.len(), plan.singles.len()), (0, 1));
    assert_eq!(get(&s.compressed_before), MIB - SHARED);
    assert_eq!(get(&s.still_shared), 0);
    assert_eq!(s.freed(), MIB - SHARED - get(&s.compressed_after));
}

#[test]
fn identical_files_free_only_the_blocks_they_do_not_share() {
    let (plan, s) = run(partly_shared(true));

    assert_eq!((plan.groups.len(), plan.singles.len()), (1, 0));
    assert_eq!(
        get(&s.compressed_before) + get(&s.dedupe_freed),
        MIB + MIB - SHARED
    );
    assert_eq!(get(&s.still_shared), 0);
    assert_eq!(s.freed(), MIB + MIB - SHARED - get(&s.compressed_after));
}

fn compressed(path: &std::path::Path) -> bool {
    std::os::macos::fs::MetadataExt::st_flags(&std::fs::metadata(path).unwrap())
        & libc::UF_COMPRESSED
        != 0
}

/// Like an environment that a package manager cloned from its cache and then rewrote in part
/// (e.g. to sign it), and then cloned once more: `env/a` and `env/b` are full clones of each
/// other, which share all but their first 64 KiB with `cache/file`. Returns the directory of
/// both and the content of all three files.
fn cloned_from_cache() -> (PathBuf, Vec<u8>) {
    let base = std::fs::canonicalize(tempdir()).unwrap();
    let (env, cache) = (base.join("env"), base.join("cache"));
    std::fs::create_dir(&env).unwrap();
    std::fs::create_dir(&cache).unwrap();
    let data = text(MIB as usize, 3);
    std::fs::write(cache.join("file"), &data).unwrap();
    let cached = sys::open(&cache.join("file"), libc::O_RDONLY).unwrap();
    let dir = sys::open(&env, libc::O_RDONLY | libc::O_DIRECTORY).unwrap();
    sys::fclonefileat(cached.as_raw_fd(), dir.as_raw_fd(), c"a").unwrap();
    let a = std::fs::OpenOptions::new()
        .write(true)
        .open(env.join("a"))
        .unwrap();
    a.write_all_at(&data[..SHARED as usize], 0).unwrap();
    a.sync_all().unwrap();
    drop(a);
    let a = sys::open(&env.join("a"), libc::O_RDONLY).unwrap();
    sys::fclonefileat(a.as_raw_fd(), dir.as_raw_fd(), c"b").unwrap();
    let attrs = sys::file_attrs(&env.join("a")).unwrap();
    assert_eq!((attrs.clone_refcnt, attrs.private_size), (2, 0));
    (base, data)
}

#[test]
fn compresses_files_together_with_the_cache_they_were_cloned_from() {
    let (base, data) = cloned_from_cache();

    let (plan, s) = run(base.clone());

    assert_eq!((plan.groups.len(), plan.singles.len()), (1, 0));
    assert_eq!(
        get(&s.compressed_files),
        1,
        "skipped: {:?}, incompressible: {}, shared: {}",
        s.skipped.lock().unwrap(),
        get(&s.incompressible_files),
        get(&s.still_shared),
    );
    assert_eq!(get(&s.still_shared), 0);
    assert!(s.skipped.lock().unwrap().is_empty());
    for path in ["env/a", "env/b", "cache/file"] {
        assert!(compressed(&base.join(path)), "{path}");
        assert_eq!(std::fs::read(base.join(path)).unwrap(), data, "{path}");
    }
    assert_eq!(get(&s.cloned_files), 2);
    assert_eq!(get(&s.compressed_before), MIB);
    for path in ["env/a", "env/b", "cache/file"] {
        let ext = sys::ext_flags(&base.join(path)).unwrap();
        assert_ne!(ext & sys::EF_SHARES_ALL_BLOCKS, 0, "{path} is a clone");
    }
}

#[test]
fn keeps_no_compressed_copy_if_files_outside_share_all_blocks() {
    let (base, data) = cloned_from_cache();
    let root = base.join("env");
    // A second partial clone of the cache, which shares its blocks with no file under `root`.
    let cached = sys::open(&base.join("cache/file"), libc::O_RDONLY).unwrap();
    let dir = sys::open(&root, libc::O_RDONLY | libc::O_DIRECTORY).unwrap();
    sys::fclonefileat(cached.as_raw_fd(), dir.as_raw_fd(), c"c").unwrap();
    let c = std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("c"))
        .unwrap();
    c.write_all_at(&data[..SHARED as usize], 0).unwrap();
    c.sync_all().unwrap();

    let (plan, s) = run(root.clone());

    assert_eq!((plan.groups.len(), plan.singles.len()), (1, 0));
    assert_eq!(get(&s.compressed_files), 0);
    assert_eq!(get(&s.partial_groups), 0);
    for name in ["a", "b", "c"] {
        assert!(!compressed(&root.join(name)), "{name}");
        assert_eq!(std::fs::read(root.join(name)).unwrap(), data, "{name}");
    }
    let attrs = sys::file_attrs(&root.join("c")).unwrap();
    assert_eq!(
        (attrs.clone_refcnt, attrs.private_size),
        (3, 0),
        "c became a clone of a and b"
    );
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);
}

#[test]
fn leaves_clones_alone_whose_blocks_files_outside_share() {
    let (base, data) = cloned_from_cache();
    let root = base.join("env");

    let (plan, s) = run(root.clone());

    assert_eq!((plan.groups.len(), plan.singles.len()), (1, 0));
    assert_eq!(get(&s.compressed_files), 0);
    assert_eq!(get(&s.still_shared_files), 0);
    assert_eq!(
        s.skipped
            .lock()
            .unwrap()
            .iter()
            .filter(|(reason, _)| reason.reason_code == ReasonCode::SharedOutsidePaths)
            .map(|(_, count)| *count)
            .sum::<u64>(),
        2
    );
    for name in ["a", "b"] {
        assert!(!compressed(&root.join(name)), "{name}");
        assert_eq!(std::fs::read(root.join(name)).unwrap(), data, "{name}");
    }
    let attrs = sys::file_attrs(&root.join("a")).unwrap();
    assert_eq!(
        (attrs.clone_refcnt, attrs.private_size),
        (2, 0),
        "a and b are clones of each other again"
    );
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
}

#[test]
fn deoptimization_materializes_compressed_files() {
    let base = std::fs::canonicalize(tempdir()).unwrap();
    let path = base.join("document");
    let data = text(500_000, 21);
    std::fs::write(&path, &data).unwrap();
    let journal = veliqo_persistence::JsonlJournal::new(Some(base.with_extension("jsonl")));
    let scan_now = || {
        crate::scan::scan(
            std::slice::from_ref(&base),
            &crate::scan::Options {
                exclude: &[],
                open_for_writing: &HashSet::new(),
                min_size: 1,
                dry_run: false,
            },
            &crate::scan::ScanStats::default(),
        )
    };
    let settings = Settings {
        algorithm: Algorithm::Auto,
        dry_run: false,
        min_saving: 0.1,
        durable: false,
        max_read_overhead_percent: None,
    };
    let compress_opts = Options {
        dry_run: false,
        dedupe: false,
        compress: true,
        decompress: false,
        min_size: 1,
        verbose: false,
        compression: Settings { ..settings },
    };
    let scan = scan_now();
    // Elapsed worker time must not decide whether this fixture compresses.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    let runner = Runner::new(&scan, &compress_opts, Incompressible::load(None, 0))
        .with_journal(&journal)
        .with_rates(rates);
    let plan = runner.plan();
    runner.execute(&plan);
    runner.finish();
    assert!(compressed(&path), "the fixture is compressed first");

    let materialize_opts = Options {
        dry_run: false,
        dedupe: false,
        compress: false,
        decompress: true,
        min_size: 1,
        verbose: false,
        compression: Settings { ..settings },
    };
    let scan = scan_now();
    let runner =
        Runner::new(&scan, &materialize_opts, Incompressible::load(None, 0)).with_journal(&journal);
    let plan = runner.plan();
    assert_eq!(plan.decompressions.len(), 1);
    runner.execute(&plan);
    let stats = runner.finish().stats;
    assert_eq!(stats.deoptimized_files.load(Ordering::Relaxed), 1);
    assert!(!compressed(&path));
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);
}

#[test]
fn deoptimization_separates_shared_extents() {
    let base = std::fs::canonicalize(tempdir()).unwrap();
    let source = base.join("source");
    let target = base.join("target");
    let data = text(1 << 20, 22);
    std::fs::write(&source, &data).unwrap();
    let src = sys::open(&source, libc::O_RDONLY).unwrap();
    let dir = sys::open(&base, libc::O_RDONLY | libc::O_DIRECTORY).unwrap();
    sys::fclonefileat(src.as_raw_fd(), dir.as_raw_fd(), c"target").unwrap();
    let before = sys::file_attrs(&target).unwrap();
    assert!(before.clone_refcnt >= 2, "{before:?}");

    let journal = veliqo_persistence::JsonlJournal::new(Some(base.with_extension("jsonl")));
    let scan = crate::scan::scan(
        std::slice::from_ref(&target),
        &crate::scan::Options {
            exclude: &[],
            open_for_writing: &HashSet::new(),
            min_size: 1,
            dry_run: false,
        },
        &crate::scan::ScanStats::default(),
    );
    assert_eq!(scan.files.len(), 1);
    let opts = Options {
        dry_run: false,
        dedupe: false,
        compress: false,
        decompress: true,
        min_size: 1,
        verbose: false,
        compression: Settings {
            algorithm: Algorithm::Auto,
            dry_run: false,
            min_saving: 0.1,
            durable: false,
            max_read_overhead_percent: None,
        },
    };
    let runner = Runner::new(&scan, &opts, Incompressible::load(None, 0)).with_journal(&journal);
    let plan = runner.plan();
    assert_eq!(plan.decompressions.len(), 1);
    runner.execute(&plan);
    let stats = runner.finish().stats;
    assert_eq!(stats.deoptimized_files.load(Ordering::Relaxed), 1);

    let after = sys::file_attrs(&target).unwrap();
    assert_eq!(after.clone_refcnt, 1);
    assert_eq!(after.private_size, after.alloc);
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert_eq!(std::fs::read(&source).unwrap(), data);
}

#[test]
fn invalid_plans_are_rejected_before_any_work() {
    let root = partly_shared(false);
    let scan = crate::scan::scan(
        &[root],
        &crate::scan::Options {
            exclude: &[],
            open_for_writing: &HashSet::new(),
            min_size: 1,
            dry_run: true,
        },
        &crate::scan::ScanStats::default(),
    );
    let opts = Options {
        dry_run: true,
        dedupe: true,
        compress: true,
        decompress: false,
        min_size: 1,
        verbose: false,
        compression: Settings {
            algorithm: Algorithm::Auto,
            dry_run: true,
            min_saving: 0.0,
            durable: false,
            max_read_overhead_percent: None,
        },
    };
    let runner = Runner::new(&scan, &opts, Incompressible::load(None, 0));
    let plan = Plan {
        groups: vec![vec![vec![0]], vec![vec![usize::MAX]]],
        ..Plan::default()
    };
    assert_eq!(
        runner.execute_checked_with_cancel(&plan, &|| false),
        Err(InvalidPlan::UnknownFile { index: usize::MAX })
    );
    runner.execute(&plan);
    let finish = runner.finish();
    assert_eq!(finish.stats.units_done.load(Ordering::Relaxed), 0);
    assert_eq!(
        finish.stats.skipped.lock().unwrap().values().sum::<u64>(),
        1
    );
}

#[test]
fn validates_plan_structure_and_file_identity() {
    let scan = crate::scan::scan(
        &[partly_shared(true)],
        &crate::scan::Options {
            exclude: &[],
            open_for_writing: &HashSet::new(),
            min_size: 1,
            dry_run: true,
        },
        &crate::scan::ScanStats::default(),
    );
    assert!(scan.files.len() >= 2);
    let plan = |groups, singles| Plan {
        groups,
        singles,
        ..Plan::default()
    };
    assert_eq!(
        validate_plan(&scan, &plan(vec![vec![]], vec![])),
        Err(InvalidPlan::EmptyGroup { group: 0 })
    );
    assert_eq!(
        validate_plan(&scan, &plan(vec![vec![vec![]]], vec![])),
        Err(InvalidPlan::EmptyFamily {
            group: 0,
            family: 0
        })
    );
    assert_eq!(
        validate_plan(&scan, &plan(vec![vec![vec![0]]], vec![(0, 0)])),
        Err(InvalidPlan::RepeatedFile { index: 0 })
    );

    let mut changed = scan.clone();
    changed.files[1].size = changed.files[0].size + 1;
    assert_eq!(
        validate_plan(&changed, &plan(vec![vec![vec![0], vec![1]]], vec![])),
        Err(InvalidPlan::IncompatibleGroup { group: 0 })
    );
    changed.files[1].size = changed.files[0].size;
    changed.files[0].ext_flags &= !sys::EF_SHARES_ALL_BLOCKS;
    assert_eq!(
        validate_plan(&changed, &plan(vec![vec![vec![0, 1]]], vec![])),
        Err(InvalidPlan::InvalidFamily {
            group: 0,
            family: 0
        })
    );
    changed.files[0].name = std::ffi::OsStr::new("../outside").into();
    assert_eq!(
        validate_plan(&changed, &plan(vec![], vec![(0, 0)])),
        Err(InvalidPlan::InvalidName { index: 0 })
    );
}
