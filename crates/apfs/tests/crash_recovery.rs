//! Subprocess crash tests: a child process is terminated with
//! `process::exit` (no destructors, no cleanup) at critical persistence
//! boundaries, and the parent then verifies preservation, recovery
//! classification, recovery actions and idempotence.
//!
//! These are process-crash tests: the OS page cache survives, so they
//! prove ordering and state-machine correctness, not power-loss
//! durability of any particular `fsync`.

#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use veliqo_apfs::compress::{self, Algorithm, Outcome, Settings};
use veliqo_apfs::recovery::{Action, apply_recovery, apply_recovery_with_rates, recover};
use veliqo_apfs::replace::{DirFd, TouchedDirs};
use veliqo_apfs::scan::{File, Scan, ScanStats, scan};
use veliqo_domain::{
    JournalAction, JournalIdentity, JournalOperation, JournalOutcome, JournalRecord,
};
use veliqo_persistence::{JsonlJournal, RunJournal, now_unix_ms};
use veliqo_policy::efficiency::Rates;

const SETTINGS: Settings = Settings {
    algorithm: Algorithm::Auto,
    dry_run: false,
    min_saving: 0.0,
    durable: true,
    max_read_overhead_percent: None,
};

fn tempdir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-crash-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return std::fs::canonicalize(dir).unwrap(),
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
        b"import os\n",
        b"x = 1\n",
    ];
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(words[(state % 6) as usize]);
    }
    out.truncate(len);
    out
}

fn fresh_scan(dir: &Path) -> Scan {
    let open_for_writing = HashSet::new();
    scan(
        &[dir.to_path_buf()],
        &veliqo_apfs::scan::Options {
            exclude: &[],
            open_for_writing: &open_for_writing,
            min_size: 1,
            dry_run: true,
        },
        &ScanStats::default(),
    )
}

fn target_file<'a>(scan: &'a Scan, name: &str) -> &'a File {
    scan.files
        .iter()
        .find(|f| &*f.name == std::ffi::OsStr::new(name))
        .expect("fixture file in scan")
}

fn identity_of(f: &File) -> JournalIdentity {
    JournalIdentity {
        dev: f.dev,
        ino: f.ino,
        size: f.size,
        ctime_sec: f.ctime.sec,
        ctime_nsec: f.ctime.nsec,
        mtime_sec: f.mtime.sec,
        mtime_nsec: f.mtime.nsec,
        generation: f.generation,
    }
}

fn hash_hex(data: &[u8]) -> String {
    blake3::hash(data)
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn started_operation(scan: &Scan, target: &File, data: &[u8]) -> JournalOperation {
    JournalOperation {
        action: JournalAction::Compress,
        target: scan.path(target).to_str().unwrap().to_string(),
        source: None,
        bytes: target.size,
        outcome: JournalOutcome::Started,
        identity: Some(identity_of(target)),
        content_hash: Some(hash_hex(data)),
    }
}

/// Child-process entry point. In a normal test run (no `CRASH_POINT`
/// env) it returns immediately; under `spawn_crash` it performs the
/// named prefix of an operation and exits with code 91 (or 0 for the
/// writers point), simulating abrupt process death.
#[test]
fn crash_child_entry() {
    let Ok(point) = std::env::var("CRASH_POINT") else {
        return;
    };
    let dir = PathBuf::from(std::env::var("CRASH_DIR").unwrap());
    let journal_path = PathBuf::from(std::env::var("CRASH_JOURNAL").unwrap());
    let target_path = PathBuf::from(std::env::var("CRASH_TARGET").unwrap());
    let journal = JsonlJournal::new(Some(journal_path));

    if point == "writers" {
        let id = std::env::var("CRASH_ID").unwrap_or_default();
        for i in 0..25 {
            journal
                .record(&JournalRecord::operation(
                    now_unix_ms(),
                    JournalOperation {
                        action: JournalAction::Deduplicate,
                        target: format!("writer-{id}-{i}"),
                        source: None,
                        bytes: 1,
                        outcome: JournalOutcome::Started,
                        identity: None,
                        content_hash: None,
                    },
                ))
                .unwrap();
        }
        std::process::exit(0);
    }

    let data = std::fs::read(&target_path).unwrap();
    let scan = fresh_scan(&dir);
    let file = target_file(&scan, target_path.file_name().unwrap().to_str().unwrap()).clone();
    let operation = started_operation(&scan, &file, &data);

    if point == "partial_journal" {
        let torn = JsonlJournal::new(Some(PathBuf::from(std::env::var("CRASH_JOURNAL").unwrap())))
            .with_faults(true, false);
        let _ = torn.record(&JournalRecord::operation(now_unix_ms(), operation));
        std::process::exit(91);
    }

    journal.record(&JournalRecord::started(1)).unwrap();
    journal
        .record(&JournalRecord::operation(now_unix_ms(), operation))
        .unwrap();

    if point == "after_start" {
        std::process::exit(91);
    }

    let touched = TouchedDirs::new();
    let dir_fd = DirFd::open(&scan.dirs, file.dir, &touched).unwrap();
    // This exercises crash ordering, not the elapsed-time cost policy.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    let submitted = std::sync::atomic::AtomicU64::new(0);
    let prepared = match compress::prepare_with_policy(&dir_fd, &file, &SETTINGS, rates, &submitted)
        .unwrap()
    {
        Outcome::Compressed {
            prepared: Some(prepared),
            ..
        } => prepared,
        _ => panic!("child expected a compressed copy"),
    };
    if point == "after_prepare" {
        // Death with the prepared copy still under its temp name: no
        // destructor runs, so the temp file is orphaned like a real crash.
        std::process::exit(91);
    }
    assert_eq!(point, "after_swap", "unknown crash point {point}");
    let (replaced, _) = prepared.commit(&file, false).unwrap();
    let _ = replaced;
    // Death after the swap, before the settlement record.
    std::process::exit(91);
}

fn spawn(point: &str, dir: &Path, journal: &Path, target: &Path) -> std::process::ExitStatus {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child_entry", "--nocapture"])
        .env("CRASH_POINT", point)
        .env("CRASH_DIR", dir)
        .env("CRASH_JOURNAL", journal)
        .env("CRASH_TARGET", target)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(91), "child must die at the crash point");
    status
}

fn fixture() -> (PathBuf, PathBuf, PathBuf, Vec<u8>) {
    let dir = tempdir();
    let target = dir.join("file");
    let data = text(400_000, 7);
    std::fs::write(&target, &data).unwrap();
    let journal = dir.with_extension("jsonl");
    (dir, target, journal, data)
}

#[test]
fn crash_after_journal_start_redoes_the_operation() {
    let (dir, target, journal_path, data) = fixture();
    spawn("after_start", &dir, &journal_path, &target);
    assert_eq!(std::fs::read(&target).unwrap(), data, "original untouched");
    assert!(!target_file(&fresh_scan(&dir), "file").is_compressed());

    let journal = JsonlJournal::new(Some(journal_path));
    let scan = fresh_scan(&dir);
    let report = recover(&scan, &journal);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].action, Action::Retry, "{report:?}");
    assert!(report.artifacts.is_empty());

    let (_, outcome) = apply_recovery(&scan, &journal);
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(outcome.errors.is_empty(), "{outcome:?}");
    assert!(target_file(&fresh_scan(&dir), "file").is_compressed());
    assert_eq!(std::fs::read(&target).unwrap(), data);

    let (_, second) = apply_recovery(&fresh_scan(&dir), &journal);
    assert!(second.settled_completed.is_empty() && second.errors.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn crash_after_prepare_preserves_original_and_orphan() {
    let (dir, target, journal_path, data) = fixture();
    spawn("after_prepare", &dir, &journal_path, &target);
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert!(!target_file(&fresh_scan(&dir), "file").is_compressed());
    let orphans: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(veliqo_apfs::replace::TMP_MARKER)
        })
        .collect();
    assert_eq!(orphans.len(), 1, "crashed prepare leaves its temp copy");

    let journal = JsonlJournal::new(Some(journal_path));
    let scan = fresh_scan(&dir);
    let report = recover(&scan, &journal);
    assert_eq!(report.findings[0].action, Action::Retry, "{report:?}");
    assert_eq!(report.artifacts, orphans, "orphan is reported");

    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    let (_, outcome) = apply_recovery_with_rates(&scan, &journal, rates);
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(target_file(&fresh_scan(&dir), "file").is_compressed());
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert!(orphans[0].exists(), "ambiguous artifact is never deleted");
    let _ = std::fs::remove_file(&orphans[0]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn crash_after_swap_is_verified_complete_and_settled() {
    let (dir, target, journal_path, data) = fixture();
    spawn("after_swap", &dir, &journal_path, &target);
    assert!(target_file(&fresh_scan(&dir), "file").is_compressed());
    assert_eq!(std::fs::read(&target).unwrap(), data);
    let ino_before = target_file(&fresh_scan(&dir), "file").ino;

    let journal = JsonlJournal::new(Some(journal_path));
    let scan = fresh_scan(&dir);
    let report = recover(&scan, &journal);
    assert_eq!(report.findings[0].action, Action::Complete, "{report:?}");

    let (_, outcome) = apply_recovery(&scan, &journal);
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(outcome.errors.is_empty(), "{outcome:?}");
    assert_eq!(
        target_file(&fresh_scan(&dir), "file").ino,
        ino_before,
        "settling a complete operation does not touch the file"
    );
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert!(journal.scan().unwrap().in_flight().is_empty());

    let (_, second) = apply_recovery(&fresh_scan(&dir), &journal);
    assert!(second.settled_completed.is_empty() && second.errors.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_reader_can_read_after_optimizer_exits() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let (dir, target, journal, data) = fixture();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    let attribute = c"com.example.veliqo-test";
    {
        let file = std::fs::File::open(&target).unwrap();
        veliqo_apfs::sys::set_xattr(file.as_raw_fd(), attribute, b"preserve", 0, 0).unwrap();
    }
    spawn("after_swap", &dir, &journal, &target);

    // The child has exited. Read through an ordinary OS process without
    // loading Veliqo or using its decompression code.
    let output = Command::new("/bin/cat").arg(&target).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, data);
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let file = std::fs::File::open(&target).unwrap();
    let attributes = veliqo_apfs::sys::list_xattrs(file.as_raw_fd()).unwrap();
    assert!(
        attributes
            .iter()
            .any(|(name, value)| name.as_c_str() == attribute && value == b"preserve")
    );
    std::fs::remove_file(journal).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[derive(Debug, PartialEq, Eq)]
struct PreservedMetadata {
    mode: u32,
    uid: u32,
    gid: u32,
    links: u64,
    flags: u32,
    created: veliqo_apfs::sys::Timespec,
    modified: veliqo_apfs::sys::Timespec,
    added: veliqo_apfs::sys::Timespec,
    attributes: Vec<(std::ffi::CString, Vec<u8>)>,
}

fn preserved_metadata(path: &Path) -> PreservedMetadata {
    use std::os::fd::AsRawFd;
    use std::os::macos::fs::MetadataExt as MacMetadataExt;
    use std::os::unix::fs::MetadataExt;

    let file = std::fs::File::open(path).unwrap();
    let metadata = file.metadata().unwrap();
    let times = veliqo_apfs::sys::get_times(file.as_raw_fd()).unwrap();
    let mut attributes = veliqo_apfs::sys::list_xattrs(file.as_raw_fd()).unwrap();
    attributes.retain(|(name, _)| {
        name.as_c_str() != veliqo_apfs::sys::XATTR_DECMPFS
            && name.as_c_str() != veliqo_apfs::sys::XATTR_RESOURCE_FORK
    });
    attributes.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    PreservedMetadata {
        mode: metadata.mode(),
        uid: metadata.uid(),
        gid: metadata.gid(),
        links: metadata.nlink(),
        flags: MacMetadataExt::st_flags(&metadata) & !libc::UF_COMPRESSED,
        created: times.crtime,
        modified: times.mtime,
        added: times.addedtime,
        attributes,
    }
}

#[test]
fn crash_boundaries_preserve_native_metadata_through_recovery() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    for (point, action) in [
        ("after_start", Action::Retry),
        ("after_prepare", Action::Retry),
        ("after_swap", Action::Complete),
    ] {
        let (dir, target, journal_path, data) = fixture();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        let fd = veliqo_apfs::sys::open(&target, libc::O_RDONLY).unwrap();
        veliqo_apfs::sys::set_xattr(fd.as_raw_fd(), c"user.veliqo.test", b"preserved", 0, 0)
            .unwrap();
        veliqo_apfs::sys::fchflags(fd.as_raw_fd(), libc::UF_NODUMP).unwrap();
        drop(fd);
        let before = preserved_metadata(&target);

        spawn(point, &dir, &journal_path, &target);
        assert_eq!(
            preserved_metadata(&target),
            before,
            "{point}: before recovery"
        );
        let journal = JsonlJournal::new(Some(journal_path.clone()));
        let scan = fresh_scan(&dir);
        let report = recover(&scan, &journal);
        assert_eq!(report.findings[0].action, action, "{point}: {report:?}");
        let rates = Rates {
            bytes_per_worker_ms: 0,
            ..Rates::default()
        };
        let (_, outcome) = apply_recovery_with_rates(&scan, &journal, rates);
        assert_eq!(outcome.settled_completed.len(), 1, "{point}: {outcome:?}");
        assert!(outcome.errors.is_empty(), "{point}: {outcome:?}");
        assert_eq!(
            preserved_metadata(&target),
            before,
            "{point}: after recovery"
        );
        assert_eq!(std::fs::read(&target).unwrap(), data, "{point}");
        let (_, second) = apply_recovery_with_rates(&fresh_scan(&dir), &journal, rates);
        assert!(second.settled_completed.is_empty() && second.errors.is_empty());
        assert!(journal.scan().unwrap().in_flight().is_empty());
        std::fs::remove_file(journal_path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn crash_during_journal_write_leaves_detectable_corruption() {
    let (dir, target, journal_path, data) = fixture();
    spawn("partial_journal", &dir, &journal_path, &target);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        data,
        "no mutation happened"
    );

    let journal = JsonlJournal::new(Some(journal_path.clone()));
    let scan = journal.scan().unwrap();
    assert_eq!(scan.corrupt_lines, 1);
    assert!(
        scan.in_flight().is_empty(),
        "a torn start claims no operation"
    );

    // The next append terminates the torn line instead of gluing onto it.
    journal
        .record(&JournalRecord::finished(9, false, 0))
        .unwrap();
    let scan = journal.scan().unwrap();
    assert_eq!(scan.corrupt_lines, 1);
    assert_eq!(scan.records.len(), 1);
    assert_eq!(scan.records[0].timestamp_unix_ms, 9);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn torn_settlement_after_crash_blocks_recovery_mutation() {
    let (dir, target, journal_path, data) = fixture();
    spawn("after_start", &dir, &journal_path, &target);
    let journal = JsonlJournal::new(Some(journal_path.clone()));
    let started = journal.scan().unwrap().in_flight()[0].clone();
    let settlement = JournalRecord::operation(
        now_unix_ms(),
        JournalOperation {
            outcome: JournalOutcome::Completed,
            ..started
        },
    );
    let torn = JsonlJournal::new(Some(journal_path.clone())).with_faults(true, false);
    assert!(torn.record(&settlement).is_err());

    let scan = fresh_scan(&dir);
    let identity = identity_of(target_file(&scan, "file"));
    let (report, outcome) = apply_recovery(&scan, &journal);
    assert_eq!(report.corrupt_lines, 1);
    assert_eq!(report.findings.len(), 1);
    assert!(outcome.settled_completed.is_empty());
    assert!(outcome.settled_failed.is_empty());
    assert!(!outcome.errors.is_empty());
    assert_eq!(
        identity_of(target_file(&fresh_scan(&dir), "file")),
        identity
    );
    assert_eq!(std::fs::read(&target).unwrap(), data);
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_file(journal_path).unwrap();
}

#[test]
fn concurrent_subprocess_writers_do_not_corrupt_the_journal() {
    let (dir, target, journal_path, _data) = fixture();
    let mut children = Vec::new();
    for writer in 0..4 {
        // Spawn all writers first so they genuinely overlap.
        children.push(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crash_child_entry", "--nocapture"])
                .env("CRASH_POINT", "writers")
                .env("CRASH_ID", writer.to_string())
                .env("CRASH_DIR", &dir)
                .env("CRASH_JOURNAL", &journal_path)
                .env("CRASH_TARGET", &target)
                .spawn()
                .unwrap(),
        );
    }
    for mut child in children {
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
    let scan = JsonlJournal::new(Some(journal_path)).scan().unwrap();
    assert_eq!(scan.corrupt_lines, 0, "locked appends never interleave");
    assert_eq!(scan.records.len(), 4 * 25);
    let _ = std::fs::remove_dir_all(dir);
}
