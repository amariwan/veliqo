use super::*;
use crate::compress::tests::{scanned, scanned_dir, tempdir, text};
use crate::compress::{self, Settings};
use crate::replace::TouchedDirs;
use crate::{dedupe, sys};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use veliqo_domain::{JournalOutcome, JournalRecord};
use veliqo_persistence::{JsonlJournal, now_unix_ms};
use veliqo_policy::efficiency::Rates;

#[test]
fn uncertain_deduplication_does_not_try_another_source() {
    let mut attempted = Vec::new();
    let error = try_dedupe_candidates([1, 2], |candidate| {
        attempted.push(candidate);
        Err(std::io::Error::other(crate::replace::UncertainMutation(
            std::io::Error::other("swap outcome unavailable"),
        )))
    })
    .unwrap_err();
    assert!(crate::replace::is_uncertain(&error));
    assert_eq!(attempted, [1]);

    let mut attempted = Vec::new();
    try_dedupe_candidates([1, 2], |candidate| {
        attempted.push(candidate);
        if candidate == 1 {
            Err(std::io::Error::other("source unavailable"))
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(attempted, [1, 2]);
}

#[test]
fn unfinished_run_is_not_reported_clean() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"fixture").unwrap();
    let journal = JsonlJournal::new(Some(dir.join("journal.jsonl")));
    journal.record(&JournalRecord::started(1)).unwrap();
    let report = recover(&scan_of(&path), &journal);
    assert!(report.unfinished_run.is_some());
    assert!(!report.is_clean());
}

const ALL: Settings = Settings {
    algorithm: compress::Algorithm::Auto,
    dry_run: false,
    min_saving: 0.0,
    durable: false,
    max_read_overhead_percent: None,
};

#[test]
fn replacement_refuses_acl_and_resource_fork() {
    use std::os::fd::AsRawFd;
    let dir = tempdir();
    let acl_path = dir.join("acl");
    let fork_path = dir.join("fork");
    std::fs::write(&acl_path, b"acl data").unwrap();
    std::fs::write(&fork_path, b"fork data").unwrap();
    let status = std::process::Command::new("/bin/chmod")
        .args(["+a", "everyone allow read"])
        .arg(&acl_path)
        .status()
        .unwrap();
    assert!(status.success());
    let acl = sys::open(&acl_path, libc::O_RDONLY | libc::O_NOFOLLOW).unwrap();
    assert!(sys::has_acl(acl.as_raw_fd()).unwrap());
    assert!(crate::replace::Meta::read(&acl, &fresh(&acl_path)).is_err());
    let fork = sys::open(&fork_path, libc::O_RDWR | libc::O_NOFOLLOW).unwrap();
    sys::set_xattr(fork.as_raw_fd(), sys::XATTR_RESOURCE_FORK, b"fork", 0, 0).unwrap();
    assert!(crate::replace::Meta::read(&fork, &fresh(&fork_path)).is_err());
    assert_eq!(std::fs::read(&acl_path).unwrap(), b"acl data");
    assert_eq!(std::fs::read(&fork_path).unwrap(), b"fork data");
    drop((acl, fork));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancelled_materialization_preserves_original_and_removes_staging() {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(3 * 1024 * 1024, 17);
    std::fs::write(&path, &data).unwrap();
    compress(&path);
    let before = fresh(&path);
    assert!(before.is_compressed());
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    let checks = AtomicUsize::new(0);
    let submitted = AtomicU64::new(0);
    let result = compress::prepare_materialization_with_counter(
        &dir_fd,
        &before,
        &ALL,
        &|| checks.fetch_add(1, Ordering::SeqCst) >= 1,
        &submitted,
    );
    assert_eq!(
        result.err().unwrap().kind(),
        std::io::ErrorKind::Interrupted
    );
    assert!(submitted.load(Ordering::SeqCst) > 0);
    assert!(fresh(&path).is_compressed());
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    drop(dir_fd);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `scanned`, with the flags and clone attributes a real scan reports.
fn fresh(path: &Path) -> File {
    let mut f = scanned(path);
    f.ext_flags = sys::ext_flags(path).unwrap();
    f.flags = std::os::macos::fs::MetadataExt::st_flags(&std::fs::metadata(path).unwrap());
    f
}

fn scan_of(path: &Path) -> Scan {
    Scan {
        dirs: scanned_dir(path),
        files: vec![fresh(path)],
    }
}

fn journal_for(
    dir: &Path,
    action: JournalAction,
    target: &Path,
    identity: Option<JournalIdentity>,
) -> JsonlJournal {
    let hash = std::fs::read(target).ok().map(|bytes| hash_hex(&bytes));
    journal_for_full(dir, action, target, None, identity, hash)
}

fn journal_for_full(
    dir: &Path,
    action: JournalAction,
    target: &Path,
    source: Option<String>,
    identity: Option<JournalIdentity>,
    content_hash: Option<String>,
) -> JsonlJournal {
    let path = dir.with_extension("jsonl");
    let journal = JsonlJournal::new(Some(path));
    journal.record(&JournalRecord::started(1)).unwrap();
    journal
        .record(&JournalRecord::operation(
            now_unix_ms(),
            JournalOperation {
                action,
                // Scans canonicalize their directories; record the
                // canonical path the scanner will report.
                target: std::fs::canonicalize(target)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string(),
                source,
                bytes: 0,
                outcome: JournalOutcome::Started,
                identity,
                content_hash,
            },
        ))
        .unwrap();
    journal
}

fn compress(path: &Path) {
    let dirs = scanned_dir(path);
    let touched = TouchedDirs::new();
    let dir = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    let f = fresh(path);
    // Elapsed worker time must not decide this fixture's outcome.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    let submitted = std::sync::atomic::AtomicU64::new(0);
    match compress::prepare_with_policy(&dir, &f, &ALL, rates, &submitted).unwrap() {
        compress::Outcome::Compressed {
            prepared: Some(p), ..
        } => {
            let (replaced, _) = p.commit(&f, false).unwrap();
            assert!(matches!(replaced, crate::replace::Replaced::Clean));
        }
        other => panic!(
            "expected a compressed copy, got {}",
            matches!(other, compress::Outcome::Compressed { prepared: None, .. })
        ),
    }
}

#[test]
fn unchanged_target_is_retry_and_recovery_is_idempotent() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(200_000, 5);
    std::fs::write(&path, &data).unwrap();
    let before = fresh(&path);
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&before)),
    );

    let scan = scan_of(&path);
    let first = recover(&scan, &journal);
    let second = recover(&scan, &journal);
    assert_eq!(first, second, "repeated recovery reports identically");
    assert_eq!(first.findings.len(), 1);
    assert_eq!(first.findings[0].action, Action::Retry);
    assert_eq!(first.unfinished_run, Some(JournalRecord::started(1)));
    assert!(first.artifacts.is_empty());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        data,
        "recovery changed nothing"
    );
}

#[test]
fn settled_operations_have_no_findings() {
    // Process terminated after the settlement record: not recovery work.
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(200_000, 6)).unwrap();
    let journal_path = dir.with_extension("jsonl");
    let journal = JsonlJournal::new(Some(journal_path));
    journal.record(&JournalRecord::started(1)).unwrap();
    let op = |outcome| JournalOperation {
        action: JournalAction::Compress,
        target: path.to_str().unwrap().into(),
        source: None,
        bytes: 0,
        outcome,
        identity: Some(journal_identity(&fresh(&path))),
        content_hash: None,
    };
    journal
        .record(&JournalRecord::operation(2, op(JournalOutcome::Started)))
        .unwrap();
    journal
        .record(&JournalRecord::operation(3, op(JournalOutcome::Completed)))
        .unwrap();
    journal
        .record(&JournalRecord::finished(4, false, 0))
        .unwrap();

    let report = recover(&scan_of(&path), &journal);
    assert!(report.findings.is_empty());
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn compressed_target_is_complete_and_metadata_is_preserved() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(700_000, 7);
    std::fs::write(&path, &data).unwrap();
    {
        let fd = sys::open(&path, libc::O_RDWR).unwrap();
        sys::set_xattr(fd.as_raw_fd(), c"user.veliqo.test", b"kept", 0, 0).unwrap();
    }
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    let before = fresh(&path);
    // Crash window: started and mutation done, settlement lost.
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&before)),
    );
    compress(&path);
    assert_ne!(journal_identity(&fresh(&path)), journal_identity(&before));

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Complete, "{report:?}");

    let meta = std::fs::metadata(&path).unwrap();
    assert_ne!(
        std::os::macos::fs::MetadataExt::st_flags(&meta) & libc::UF_COMPRESSED,
        0
    );
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read(&path).unwrap(), data);
    let fd = sys::open(&path, libc::O_RDONLY).unwrap();
    assert!(
        sys::list_xattrs(fd.as_raw_fd())
            .unwrap()
            .iter()
            .any(|(n, v)| n.as_c_str() == c"user.veliqo.test" && v == b"kept")
    );
}

#[test]
fn missing_target_is_blocked_empty_scan() {
    let dir = tempdir();
    let path = dir.join("gone");
    std::fs::write(&path, text(200_000, 9)).unwrap();
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&fresh(&path))),
    );
    std::fs::remove_file(&path).unwrap();

    let report = recover(&scan_of_missing(), &journal);
    assert_eq!(report.findings[0].action, Action::Blocked);

    fn scan_of_missing() -> Scan {
        Scan {
            dirs: Vec::new(),
            files: Vec::new(),
        }
    }
}

#[test]
fn concurrently_modified_target_is_blocked_and_preserved() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(200_000, 10)).unwrap();
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&fresh(&path))),
    );
    // A concurrent writer changes the file during the operation.
    std::thread::sleep(std::time::Duration::from_millis(10));
    let modified = text(200_000, 11);
    std::fs::write(&path, &modified).unwrap();

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Blocked, "{report:?}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        modified,
        "the concurrent modification is preserved, never reverted"
    );
}

#[test]
fn legacy_record_without_identity_is_blocked() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(200_000, 12)).unwrap();
    let journal = journal_for(&dir, JournalAction::Compress, &path, None);

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Blocked);
    assert!(report.findings[0].detail.contains("no file identity"));
}

#[test]
fn deduplicated_target_is_complete_plain_target_is_retry() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    let data = text(300_000, 13);
    std::fs::write(&source, &data).unwrap();
    std::fs::write(&target, &data).unwrap();

    let before = fresh(&target);
    let journal = journal_for(
        &dir,
        JournalAction::Deduplicate,
        &target,
        Some(journal_identity(&before)),
    );
    // Before the mutation: retry. After the clone swap: complete.
    let scan_before = Scan {
        dirs: scanned_dir(&target),
        files: vec![fresh(&source), fresh(&target)],
    };
    assert_eq!(
        recover(&scan_before, &journal).findings[0].action,
        Action::Retry
    );

    let dirs = scanned_dir(&target);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    let src_fd = sys::open(&source, libc::O_RDONLY).unwrap();
    let _ = dedupe::replace_with_clone(
        &src_fd,
        journal_identity(&fresh(&source)).into_op_identity(),
        &dir_fd,
        &fresh(&target),
        false,
    )
    .unwrap();

    let scan_after = Scan {
        dirs: scanned_dir(&target),
        files: vec![fresh(&source), fresh(&target)],
    };
    let report = recover(&scan_after, &journal);
    assert_eq!(report.findings[0].action, Action::Complete, "{report:?}");
    assert!(fresh(&target).is_pure_clone());
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert_eq!(std::fs::read(&source).unwrap(), data);
}

#[test]
fn materialized_target_is_complete() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(500_000, 14);
    std::fs::write(&path, &data).unwrap();
    compress(&path);
    assert!(fresh(&path).is_compressed());

    let compressed = fresh(&path);
    let journal = journal_for(
        &dir,
        JournalAction::Decompress,
        &path,
        Some(journal_identity(&compressed)),
    );
    // Materialize, then "lose" the settlement record.
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    match compress::prepare_materialization(&dir_fd, &fresh(&path), &ALL, &|| false).unwrap() {
        compress::MaterializeOutcome::Materialized {
            prepared: Some(p), ..
        } => {
            let (replaced, _) = p.commit(&fresh(&path), false).unwrap();
            assert!(matches!(replaced, crate::replace::Replaced::Clean));
        }
        _ => panic!("expected materialization"),
    }

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Complete, "{report:?}");
    assert!(!fresh(&path).is_compressed());
    assert_eq!(std::fs::read(&path).unwrap(), data);
}

#[test]
fn orphaned_temp_file_from_a_crashed_compression_is_reported_not_deleted() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 15);
    std::fs::write(&path, &data).unwrap();
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&fresh(&path))),
    );

    // Prepare a compressed copy, then simulate process death before
    // the swap/commit: forgetting the prepared value skips the
    // cleanup that Drop would run in a live process.
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    let prepared = match compress::prepare(&dir_fd, &fresh(&path), &ALL).unwrap() {
        compress::Outcome::Compressed {
            prepared: Some(p), ..
        } => p,
        _ => panic!("expected a compressed copy"),
    };
    let orphans: Vec<_> = std::fs::read_dir(std::fs::canonicalize(&dir).unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(crate::replace::TMP_MARKER)
        })
        .collect();
    assert_eq!(orphans.len(), 1, "forgetting leaves the temp copy behind");
    // Intentionally leak the prepared copy to simulate an orphaned
    // artifact that recovery must report instead of deleting.
    #[allow(clippy::mem_forget)]
    std::mem::forget(prepared);
    drop(dir_fd);
    drop(touched);

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Retry, "{report:?}");
    assert_eq!(report.artifacts, orphans, "the orphan is reported");
    for orphan in &report.artifacts {
        assert!(
            orphan.exists(),
            "recovery never deletes ambiguous artifacts"
        );
    }
    assert_eq!(std::fs::read(&path).unwrap(), data, "original intact");
    // Test cleanup only, after the assertions above.
    let _ = std::fs::remove_file(&orphans[0]);
}

#[test]
fn kept_changed_files_are_reported_not_deleted() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(200_000, 16);
    std::fs::write(&path, &data).unwrap();
    let kept = dir.join("file.veliqo-changed");
    std::fs::write(&kept, b"changed by an editor").unwrap();
    let journal = JsonlJournal::new(Some(dir.with_extension("jsonl")));
    journal.record(&JournalRecord::started(1)).unwrap();
    journal
        .record(&JournalRecord::finished(2, false, 0))
        .unwrap();

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(
        report.artifacts,
        vec![std::fs::canonicalize(&kept).unwrap()]
    );
    assert_eq!(std::fs::read(&kept).unwrap(), b"changed by an editor");
    assert_eq!(std::fs::read(&path).unwrap(), data);
}

#[test]
fn corrupt_journal_lines_are_reported_alongside_findings() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(200_000, 17)).unwrap();
    let journal_path = dir.with_extension("jsonl");
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&fresh(&path))),
    );
    // Append a truncated record, as an interrupted write leaves one.
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&journal_path)
            .unwrap();
        file.write_all(b"{\"schema_version\":1,\"timestamp_unix_ms\":9")
            .unwrap();
    }

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.corrupt_lines, 1);
    assert_eq!(report.findings[0].action, Action::Retry);
    assert!(!report.is_clean());

    // A torn line could have been a settlement or a conflicting start.
    // Inspection remains useful, but applying must leave the target alone.
    let before = journal_identity(&fresh(&path));
    let (_, outcome) = apply_recovery(&scan_of(&path), &journal);
    assert!(!outcome.errors.is_empty(), "{outcome:?}");
    assert!(outcome.settled_completed.is_empty());
    assert!(outcome.settled_failed.is_empty());
    assert_eq!(journal_identity(&fresh(&path)), before);
}

#[test]
fn a_failed_swap_preserves_the_original_and_leaves_no_temp() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(300_000, 18);
    std::fs::write(&path, &data).unwrap();
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    let prepared = match compress::prepare(&dir_fd, &fresh(&path), &ALL).unwrap() {
        compress::Outcome::Compressed {
            prepared: Some(p), ..
        } => p,
        _ => panic!("expected a compressed copy"),
    };
    crate::replace::tests::arm_swap_failure();
    let commit = prepared.commit(&fresh(&path), false);
    // Consumed by the failed swap; clear regardless so a future
    // early-exit path cannot leak the fault into another test.
    crate::replace::tests::disarm_swap_failure();
    assert!(commit.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), data, "original preserved");
    assert!(!fresh(&path).is_compressed());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(crate::replace::TMP_MARKER)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "the temp copy was cleaned up: {leftovers:?}"
    );
}

#[test]
fn a_failed_sync_preserves_the_original_and_leaves_no_temp() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(300_000, 19);
    std::fs::write(&path, &data).unwrap();
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = crate::replace::DirFd::open(&dirs, 0, &touched).unwrap();
    // prepare() fsyncs the compressed copy before it may be swapped in.
    sys::arm_sync_failure();
    let prepared_result = compress::prepare(&dir_fd, &fresh(&path), &ALL);
    // Consumed by the failed sync; clear regardless so an early-exit
    // path cannot leak the fault into another test on this thread.
    sys::disarm_sync_failure();
    assert!(prepared_result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), data, "original preserved");
    assert!(!fresh(&path).is_compressed());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(crate::replace::TMP_MARKER)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "the temp copy was cleaned up: {leftovers:?}"
    );
}

#[test]
fn materialize_space_guard_is_fail_closed_at_the_boundary() {
    // Exact requirement passes; one byte short refuses. Saturating:
    // a size near u64::MAX can never wrap into "enough space".
    assert!(compress::materialize_space_sufficient(8 << 20, 0));
    assert!(!compress::materialize_space_sufficient(1 << 20, 0));
    assert!(compress::materialize_space_sufficient((8 << 20) + 100, 100));
    assert!(!compress::materialize_space_sufficient((8 << 20) + 99, 100));
    assert!(!compress::materialize_space_sufficient(u64::MAX, u64::MAX));
    assert!(!compress::materialize_space_sufficient(0, 1));
}

fn hash_hex(data: &[u8]) -> String {
    blake3::hash(data)
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn complete_requires_a_matching_content_hash() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 31);
    std::fs::write(&path, &data).unwrap();
    let before = fresh(&path);
    compress(&path);

    // Correct recorded hash: verified complete.
    let good = journal_for_full(
        &dir,
        JournalAction::Compress,
        &path,
        None,
        Some(journal_identity(&before)),
        Some(hash_hex(&data)),
    );
    let report = recover(&scan_of(&path), &good);
    assert_eq!(report.findings[0].action, Action::Complete, "{report:?}");

    // Wrong recorded hash: identity changed and file is compressed,
    // but content does not match — blocked, never settled.
    let other_dir = tempdir();
    let bad = journal_for_full(
        &other_dir,
        JournalAction::Compress,
        &path,
        None,
        Some(journal_identity(&before)),
        Some(hash_hex(b"different content")),
    );
    let report = recover(&scan_of(&path), &bad);
    assert_eq!(report.findings[0].action, Action::Blocked, "{report:?}");
    assert!(report.findings[0].detail.contains("content does not match"));

    let missing = journal_for_full(
        &tempdir(),
        JournalAction::Compress,
        &path,
        None,
        Some(journal_identity(&before)),
        None,
    );
    let report = recover(&scan_of(&path), &missing);
    assert_eq!(report.findings[0].action, Action::Blocked, "{report:?}");
}

#[test]
fn complete_requires_the_preserved_mtime() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 32);
    std::fs::write(&path, &data).unwrap();
    let before = fresh(&path);
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&before)),
    );
    compress(&path);
    // Someone rewrites the mtime afterwards: the replacement no
    // longer matches the metadata postcondition. `utimensat` avoids
    // opening the compressed file, which would decompress it.
    let cpath = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT as _,
        },
        libc::timespec {
            tv_sec: before.mtime.sec + 60,
            tv_nsec: before.mtime.nsec,
        },
    ];
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, cpath.as_ptr(), times.as_ptr(), 0) };
    assert_eq!(
        rc,
        0,
        "utimensat failed: {}",
        std::io::Error::last_os_error()
    );

    let report = recover(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Blocked, "{report:?}");
    assert!(
        report.findings[0].detail.contains("mtime"),
        "{:?}",
        report.findings[0]
    );
}

#[test]
fn apply_settles_a_verified_complete_operation_idempotently() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 33);
    std::fs::write(&path, &data).unwrap();
    let before = fresh(&path);
    let journal = journal_for_full(
        &dir,
        JournalAction::Compress,
        &path,
        None,
        Some(journal_identity(&before)),
        Some(hash_hex(&data)),
    );
    compress(&path);
    let ino_before = fresh(&path).ino;
    let records_before = journal.scan().unwrap().records.len();

    let (report, outcome) = apply_recovery(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Complete);
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(outcome.errors.is_empty(), "{outcome:?}");
    assert_eq!(
        fresh(&path).ino,
        ino_before,
        "settling does not touch the file"
    );
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert!(journal.scan().unwrap().in_flight().is_empty());

    // Second apply is a no-op: nothing left in flight, no new records.
    let (_, second) = apply_recovery(&scan_of(&path), &journal);
    assert!(second.settled_completed.is_empty() && second.settled_failed.is_empty());
    assert_eq!(
        journal.scan().unwrap().records.len(),
        records_before + 1,
        "only the single settlement record was appended"
    );
}

#[test]
fn apply_redoes_a_retry_compression() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 34);
    std::fs::write(&path, &data).unwrap();
    let journal = journal_for_full(
        &dir,
        JournalAction::Compress,
        &path,
        None,
        Some(journal_identity(&fresh(&path))),
        Some(hash_hex(&data)),
    );

    let (report, outcome) = apply_recovery(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Retry);
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(outcome.errors.is_empty(), "{outcome:?}");
    assert!(fresh(&path).is_compressed());
    assert_eq!(std::fs::read(&path).unwrap(), data);

    let (_, second) = apply_recovery(&scan_of(&path), &journal);
    assert!(second.settled_completed.is_empty() && second.errors.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), data);
}

#[test]
fn apply_redoes_a_retry_materialization() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(400_000, 35);
    std::fs::write(&path, &data).unwrap();
    compress(&path);
    let journal = journal_for_full(
        &dir,
        JournalAction::Decompress,
        &path,
        None,
        Some(journal_identity(&fresh(&path))),
        Some(hash_hex(&data)),
    );

    let (report, outcome) = apply_recovery(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Retry, "{report:?}");
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(!fresh(&path).is_compressed());
    assert_eq!(std::fs::read(&path).unwrap(), data);
}

#[test]
fn apply_redoes_a_retry_deduplication() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    let data = text(300_000, 36);
    std::fs::write(&source, &data).unwrap();
    std::fs::write(&target, &data).unwrap();
    let journal = journal_for_full(
        &dir,
        JournalAction::Deduplicate,
        &target,
        Some(
            std::fs::canonicalize(&source)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string(),
        ),
        Some(journal_identity(&fresh(&target))),
        Some(hash_hex(&data)),
    );
    let scan = Scan {
        dirs: scanned_dir(&target),
        files: vec![fresh(&source), fresh(&target)],
    };

    let (report, outcome) = apply_recovery(&scan, &journal);
    assert_eq!(report.findings[0].action, Action::Retry, "{report:?}");
    assert_eq!(outcome.settled_completed.len(), 1, "{outcome:?}");
    assert!(fresh(&target).is_pure_clone());
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert_eq!(std::fs::read(&source).unwrap(), data);
}

#[test]
fn retry_deduplication_requires_the_recorded_content_hash() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    let data = text(300_000, 41);
    std::fs::write(&source, &data).unwrap();
    std::fs::write(&target, &data).unwrap();
    let before = journal_identity(&fresh(&target));
    let journal = journal_for_full(
        &dir,
        JournalAction::Deduplicate,
        &target,
        Some(
            std::fs::canonicalize(&source)
                .unwrap()
                .to_string_lossy()
                .into(),
        ),
        Some(before),
        Some(hash_hex(b"different content")),
    );
    let scan = Scan {
        dirs: scanned_dir(&target),
        files: vec![fresh(&source), fresh(&target)],
    };
    let (_, outcome) = apply_recovery(&scan, &journal);
    assert!(outcome.settled_completed.is_empty(), "{outcome:?}");
    assert!(!outcome.errors.is_empty(), "{outcome:?}");
    assert_eq!(journal_identity(&fresh(&target)), before);
    assert_eq!(std::fs::read(&target).unwrap(), data);
}

#[test]
fn apply_never_touches_a_blocked_operation() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(200_000, 37)).unwrap();
    let journal = journal_for(
        &dir,
        JournalAction::Compress,
        &path,
        Some(journal_identity(&fresh(&path))),
    );
    std::thread::sleep(std::time::Duration::from_millis(10));
    let modified = text(200_000, 38);
    std::fs::write(&path, &modified).unwrap();
    let records_before = journal.scan().unwrap().records.len();

    let (report, outcome) = apply_recovery(&scan_of(&path), &journal);
    assert_eq!(report.findings[0].action, Action::Blocked);
    assert!(outcome.settled_completed.is_empty() && outcome.settled_failed.is_empty());
    assert_eq!(
        journal.scan().unwrap().records.len(),
        records_before,
        "no settlement is appended for a blocked operation"
    );
    assert_eq!(std::fs::read(&path).unwrap(), modified);
}

/// A journal that fails from the Nth record on, delegating scans.
struct FailFromJournal {
    inner: JsonlJournal,
    calls: std::sync::atomic::AtomicUsize,
    fail_at: usize,
}

impl veliqo_persistence::RunJournal for FailFromJournal {
    fn record(&self, record: &JournalRecord) -> std::io::Result<()> {
        let call = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if call >= self.fail_at {
            Err(std::io::Error::other("injected settlement failure"))
        } else {
            self.inner.record(record)
        }
    }
    fn scan(&self) -> std::io::Result<veliqo_persistence::JournalScan> {
        self.inner.scan()
    }
}

#[test]
fn apply_stops_at_the_first_journal_failure() {
    // Two verified-complete operations; the first settlement fails,
    // so the second must remain unsettled (fail-closed stop).
    let dir = tempdir();
    let mut paths = Vec::new();
    for (name, seed) in [("a", 39), ("b", 40)] {
        let path = dir.join(name);
        std::fs::write(&path, text(300_000, seed)).unwrap();
        paths.push(path);
    }
    let identities: Vec<_> = paths.iter().map(|p| journal_identity(&fresh(p))).collect();
    let journal_path = dir.with_extension("jsonl");
    let journal = JsonlJournal::new(Some(journal_path.clone()));
    journal.record(&JournalRecord::started(1)).unwrap();
    for (path, identity) in paths.iter().zip(&identities) {
        journal
            .record(&JournalRecord::operation(
                2,
                JournalOperation {
                    action: JournalAction::Compress,
                    target: std::fs::canonicalize(path)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_string(),
                    source: None,
                    bytes: 0,
                    outcome: JournalOutcome::Started,
                    identity: Some(*identity),
                    content_hash: Some(hash_hex(&std::fs::read(path).unwrap())),
                },
            ))
            .unwrap();
    }
    for path in &paths {
        compress(path);
    }
    let scan = Scan {
        dirs: scanned_dir(&paths[0]),
        files: paths.iter().map(|p| fresh(p)).collect(),
    };
    let failing = FailFromJournal {
        inner: JsonlJournal::new(Some(journal_path)),
        calls: std::sync::atomic::AtomicUsize::new(0),
        fail_at: 1,
    };

    let (_, outcome) = apply_recovery(&scan, &failing);
    assert!(outcome.settled_completed.is_empty(), "{outcome:?}");
    assert!(!outcome.errors.is_empty(), "{outcome:?}");
    assert_eq!(
        failing.scan().unwrap().in_flight().len(),
        2,
        "both operations remain unsettled after a settlement failure"
    );
}
