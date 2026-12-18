use super::*;

fn tempdir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-journal-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn line(record: &JournalRecord) -> String {
    serde_json::to_string(record).unwrap()
}

#[test]
fn streaming_recovery_waits_for_a_writer_to_finish_its_record() {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempdir("stream-lock");
    let path = dir.join("runs.jsonl");
    let mut writer = open_append(&path).unwrap();
    let guard = lock_file(&writer, true).unwrap();
    let record = JournalRecord::operation(
        1,
        operation(JournalAction::Compress, "a", JournalOutcome::Started),
    );
    let line = format!("{}\n", line(&record));
    let (first, rest) = line.as_bytes().split_at(line.len() / 2);
    writer.write_all(first).unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let read_path = path.clone();
    let reader = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let result = Recovery::inspect(&JsonlJournal::new(Some(read_path)));
        result_tx.send(result).unwrap();
    });
    started_rx.recv().unwrap();
    assert!(matches!(
        result_rx.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    writer.write_all(rest).unwrap();
    drop(guard);
    let recovery = result_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    reader.join().unwrap();
    assert_eq!(recovery.corrupt_lines, 0);
    assert_eq!(recovery.in_flight, vec![record.operation.unwrap()]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cooldown_history_is_scoped_and_rejects_corruption() {
    let dir = tempdir("cooldown");
    let path = dir.join("runs.jsonl");
    let journal = JsonlJournal::new(Some(path.clone()));
    for (time, target, outcome) in [
        (1000, "expired", JournalOutcome::Completed),
        (2500, "recent", JournalOutcome::Completed),
        (4000, "future", JournalOutcome::Started),
        (2500, "failed", JournalOutcome::Failed),
        (2500, "unrelated", JournalOutcome::Completed),
    ] {
        journal
            .record(&JournalRecord::operation(
                time,
                operation(JournalAction::Compress, target, outcome),
            ))
            .unwrap();
    }
    let targets = ["expired", "recent", "future", "failed"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let recent = journal.recent_mutations(&targets, 3000, 1).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent.get("recent"), Some(&2500));
    assert_eq!(recent.get("future"), Some(&4000));
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{truncated")
        .unwrap();
    assert!(journal.recent_mutations(&targets, 3000, 1).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn long_journals_still_support_history_and_recovery() {
    use std::io::{BufWriter, Write};
    let dir = tempdir("long-history");
    let path = dir.join("runs.jsonl");
    let mut writer = BufWriter::new(File::create(&path).unwrap());
    let mut old = line(&JournalRecord::finished(1, false, 0));
    old.push_str(&" ".repeat(4096));
    old.push('\n');
    for _ in 0..4200 {
        writer.write_all(old.as_bytes()).unwrap();
    }
    writeln!(writer, "{}", line(&JournalRecord::started(2))).unwrap();
    writeln!(writer, "{}", line(&JournalRecord::finished(3, false, 42))).unwrap();
    writeln!(writer, "{}", line(&JournalRecord::started(4))).unwrap();
    writer.flush().unwrap();
    drop(writer);
    let journal = JsonlJournal::new(Some(path));
    assert!(journal.scan().is_err()); // Full record collection remains bounded.
    let runs = history(&journal).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].freed_estimated_bytes, 42);
    assert!(!runs[1].is_complete());
    assert_eq!(
        Recovery::inspect(&journal).unwrap().unfinished_run,
        Some(JournalRecord::started(4))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn records_round_trip_in_order() {
    let dir = tempdir("roundtrip");
    let path = dir.join("runs.jsonl");
    let journal = JsonlJournal::new(Some(path));
    let started = JournalRecord::started(10);
    let finished = JournalRecord::finished(20, true, 4096);
    journal.record(&started).unwrap();
    journal.record(&finished).unwrap();

    let scan = journal.scan().unwrap();
    assert_eq!(scan.records, vec![started, finished]);
    assert_eq!(scan.corrupt_lines, 0);
    assert_eq!(scan.unfinished(), None);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_started_run_without_end_is_unfinished() {
    let dir = tempdir("unfinished");
    let path = dir.join("runs.jsonl");
    let journal = JsonlJournal::new(Some(path));
    journal
        .record(&JournalRecord::finished(1, false, 0))
        .unwrap();
    journal.record(&JournalRecord::started(2)).unwrap();

    assert_eq!(
        journal.unfinished().unwrap().map(|r| r.timestamp_unix_ms),
        Some(2)
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn corrupted_and_truncated_lines_are_counted_not_trusted() {
    let dir = tempdir("corrupt");
    let path = dir.join("runs.jsonl");
    let good = line(&JournalRecord::started(1));
    // The last line is an interrupted write: valid JSON prefix, no closing brace.
    let content = format!("{good}\nnot a record\n{{\"schema_version\":1,\"timestamp_unix_ms\":2");
    fs::write(&path, content).unwrap();

    let scan = JsonlJournal::new(Some(path)).scan().unwrap();
    assert_eq!(scan.records.len(), 1);
    assert_eq!(scan.corrupt_lines, 2);
    assert_eq!(scan.unfinished().map(|r| r.timestamp_unix_ms), Some(1));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_truncated_start_write_does_not_claim_a_run() {
    let dir = tempdir("truncated");
    let path = dir.join("runs.jsonl");
    fs::write(&path, "{\"schema_version\":1,\"timestamp_unix_ms\":").unwrap();

    let scan = JsonlJournal::new(Some(path)).scan().unwrap();
    assert_eq!(scan.corrupt_lines, 1);
    assert_eq!(scan.unfinished(), None);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn foreign_schema_versions_are_ignored() {
    let dir = tempdir("schema");
    let path = dir.join("runs.jsonl");
    let mut record = JournalRecord::started(1);
    record.schema_version = 99;
    fs::write(&path, format!("{}\n", line(&record))).unwrap();

    let scan = JsonlJournal::new(Some(path)).scan().unwrap();
    assert!(scan.records.is_empty());
    assert_eq!(scan.corrupt_lines, 1);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_missing_or_disabled_journal_is_empty() {
    let dir = tempdir("missing");
    let missing = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    assert_eq!(missing.scan().unwrap(), JournalScan::default());

    let disabled = JsonlJournal::new(None);
    disabled.record(&JournalRecord::started(1)).unwrap();
    assert_eq!(disabled.scan().unwrap(), JournalScan::default());
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn appending_does_not_write_through_a_symlink() {
    let dir = tempdir("symlink");
    let valuable = dir.join("valuable");
    fs::write(&valuable, b"precious").unwrap();
    let path = dir.join("runs.jsonl");
    std::os::unix::fs::symlink(&valuable, &path).unwrap();

    assert!(
        JsonlJournal::new(Some(path))
            .record(&JournalRecord::started(1))
            .is_err()
    );
    assert_eq!(fs::read(&valuable).unwrap(), b"precious");
    let _ = fs::remove_dir_all(dir);
}

fn operation(action: JournalAction, target: &str, outcome: JournalOutcome) -> JournalOperation {
    JournalOperation {
        action,
        target: target.into(),
        source: None,
        bytes: 10,
        outcome,
        identity: None,
        content_hash: None,
    }
}

#[test]
fn operations_are_reported_in_flight_without_ending_the_run() {
    let dir = tempdir("operation");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    let records = [
        JournalRecord::started(1),
        JournalRecord::operation(
            2,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            3,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Completed),
        ),
        JournalRecord::operation(
            4,
            operation(JournalAction::Deduplicate, "b", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            5,
            operation(JournalAction::Compress, "c", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            6,
            operation(JournalAction::Compress, "c", JournalOutcome::Failed),
        ),
    ];
    for record in &records {
        journal.record(record).unwrap();
    }

    let recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(recovery.unfinished_run, Some(JournalRecord::started(1)));
    assert_eq!(
        recovery.in_flight,
        vec![operation(
            JournalAction::Deduplicate,
            "b",
            JournalOutcome::Started
        )]
    );
    assert_eq!(recovery.corrupt_lines, 0);
    assert!(!recovery.is_clean());
    let warnings = recovery.to_string();
    assert!(warnings.contains("did not finish"), "{warnings}");
    assert!(
        warnings.contains("deduplication of b was interrupted"),
        "{warnings}"
    );
    assert!(
        !warnings.contains("of a was interrupted"),
        "settled operations are not reported: {warnings}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_settlement_cannot_close_a_different_operation_on_the_same_target() {
    let dir = tempdir("distinct-operations");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    let mut first = operation(JournalAction::Compress, "a", JournalOutcome::Started);
    first.content_hash = Some("first".into());
    let mut second = first.clone();
    second.content_hash = Some("second".into());
    let mut settled = first.clone();
    settled.outcome = JournalOutcome::Completed;
    for op in [first, second.clone(), settled] {
        journal.record(&JournalRecord::operation(1, op)).unwrap();
    }
    assert_eq!(journal.scan().unwrap().in_flight(), vec![&second]);
    assert_eq!(Recovery::inspect(&journal).unwrap().in_flight, vec![second]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_finished_run_with_settled_operations_is_clean() {
    let dir = tempdir("clean");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    for record in [
        JournalRecord::started(1),
        JournalRecord::operation(
            2,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            3,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Completed),
        ),
        JournalRecord::finished(4, false, 1024),
    ] {
        journal.record(&record).unwrap();
    }

    let recovery = Recovery::inspect(&journal).unwrap();
    assert!(recovery.is_clean(), "{recovery:?}");
    assert_eq!(recovery.to_string(), "");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_corrupted_operation_line_is_counted_not_trusted() {
    let dir = tempdir("corrupt-operation");
    let path = dir.join("runs.jsonl");
    let started = JournalRecord::operation(
        2,
        operation(JournalAction::Deduplicate, "a", JournalOutcome::Started),
    );
    let content = format!(
        "{}\n{}",
        line(&started),
        "{\"schema_version\":1,\"phase\":\"operation\",\"operation\":"
    );
    fs::write(&path, content).unwrap();

    let recovery = Recovery::inspect(&JsonlJournal::new(Some(path))).unwrap();
    assert_eq!(recovery.in_flight.len(), 1);
    assert_eq!(recovery.corrupt_lines, 1);
    assert!(
        recovery
            .to_string()
            .contains("1 journal lines were unreadable")
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_finished_run_does_not_hide_an_unsettled_operation() {
    // Run-level and per-operation recovery are independent: ending the run
    // must not erase the record of a target that never settled.
    let dir = tempdir("finished-with-operation");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    for record in [
        JournalRecord::started(1),
        JournalRecord::operation(
            2,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Started),
        ),
        JournalRecord::finished(3, false, 0),
    ] {
        journal.record(&record).unwrap();
    }

    let recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(recovery.unfinished_run, None);
    assert_eq!(recovery.in_flight.len(), 1);
    assert_eq!(recovery.in_flight[0].target, "a");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn run_history_pairs_starts_with_ends_and_counts_operations() {
    let dir = tempdir("history");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    for record in [
        JournalRecord::started(10),
        JournalRecord::operation(
            11,
            operation(JournalAction::Compress, "a", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            12,
            operation(JournalAction::Compress, "a", JournalOutcome::Completed),
        ),
        JournalRecord::operation(
            13,
            operation(JournalAction::Deduplicate, "b", JournalOutcome::Started),
        ),
        JournalRecord::finished(20, false, 4096),
        JournalRecord::started(30),
        JournalRecord::operation(
            31,
            operation(JournalAction::Deduplicate, "c", JournalOutcome::Started),
        ),
    ] {
        journal.record(&record).unwrap();
    }

    let runs = history(&journal).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].started_unix_ms, 10);
    assert_eq!(runs[0].finished_unix_ms, Some(20));
    assert_eq!(runs[0].duration_ms(), Some(10));
    assert!(runs[0].is_complete());
    assert_eq!(runs[0].freed_estimated_bytes, 4096);
    assert_eq!(runs[0].operations_started, 2);
    assert_eq!(runs[0].operations_settled, 1);
    assert_eq!(runs[1].started_unix_ms, 30);
    assert!(!runs[1].is_complete());
    assert_eq!(runs[1].operations_started, 1);
    assert_eq!(runs[1].operations_settled, 0);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn records_without_an_operation_still_deserialize() {
    let legacy = r#"{"schema_version":1,"timestamp_unix_ms":7,"interrupted":false,"freed_estimated_bytes":0}"#;
    let record: JournalRecord = serde_json::from_str(legacy).unwrap();
    assert_eq!(record.phase, JournalPhase::Finished);
    assert_eq!(record.operation, None);
}

#[test]
fn an_interrupted_write_leaves_a_truncated_unreadable_record() {
    // Disk-full mid-append: the partial line must be detected as
    // corruption, never trusted as a record, and never fatal to scan.
    let dir = tempdir("partial-write");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl"))).with_faults(true, false);
    let error = journal.record(&JournalRecord::started(1)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WriteZero);

    let scan = journal.scan().unwrap();
    assert!(
        scan.records.is_empty(),
        "the truncated line is not a record"
    );
    assert_eq!(scan.corrupt_lines, 1);
    assert_eq!(scan.unfinished(), None, "no run is claimed by a torn write");

    // The fault fires once; the next record appends normally after it.
    journal.record(&JournalRecord::started(2)).unwrap();
    let scan = journal.scan().unwrap();
    assert_eq!(scan.records.len(), 1);
    assert_eq!(scan.corrupt_lines, 1);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_failed_synchronization_is_reported_and_the_next_record_succeeds() {
    // The record reached the file but its durability was not
    // established: record() must fail so the caller can go fail-closed.
    let dir = tempdir("failed-sync");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl"))).with_faults(false, true);
    assert!(journal.record(&JournalRecord::started(1)).is_err());

    let scan = journal.scan().unwrap();
    assert_eq!(scan.records.len(), 1, "the bytes are there, unsynced");
    assert_eq!(scan.corrupt_lines, 0);
    assert_eq!(scan.unfinished().map(|r| r.timestamp_unix_ms), Some(1));

    journal
        .record(&JournalRecord::finished(2, false, 0))
        .unwrap();
    let scan = journal.scan().unwrap();
    assert_eq!(scan.records.len(), 2);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn repeated_scans_are_idempotent() {
    let dir = tempdir("rescan");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    journal.record(&JournalRecord::started(1)).unwrap();
    journal
        .record(&JournalRecord::operation(
            2,
            operation(JournalAction::Deduplicate, "a", JournalOutcome::Started),
        ))
        .unwrap();

    let first = journal.scan().unwrap();
    let second = journal.scan().unwrap();
    assert_eq!(first, second);
    let first_recovery = Recovery::inspect(&journal).unwrap();
    let second_recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(first_recovery, second_recovery);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn concurrent_writers_never_interleave_records() {
    // Threads and processes share one journal file through separate
    // descriptors; flock must serialize appends so every line stays
    // a whole, readable record.
    let dir = tempdir("concurrent-writers");
    let path = dir.join("runs.jsonl");
    let writers = 8;
    let records_per_writer = 40;
    let handles: Vec<_> = (0..writers)
        .map(|writer| {
            let path = path.clone();
            std::thread::spawn(move || {
                let journal = JsonlJournal::new(Some(path));
                for i in 0..records_per_writer {
                    journal
                        .record(&JournalRecord::operation(
                            (writer * 1000 + i) as u128,
                            operation(
                                JournalAction::Deduplicate,
                                &format!("target-{writer}-{i}"),
                                JournalOutcome::Started,
                            ),
                        ))
                        .unwrap();
                    // Concurrent scans must also stay clean.
                    let scan = journal.scan().unwrap();
                    assert_eq!(scan.corrupt_lines, 0);
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let scan = JsonlJournal::new(Some(path)).scan().unwrap();
    assert_eq!(scan.corrupt_lines, 0);
    assert_eq!(scan.records.len(), writers * records_per_writer);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn non_regular_journals_are_refused() {
    let dir = tempdir("non-regular");
    let journal = JsonlJournal::new(Some(dir.clone()));
    assert_eq!(
        journal.scan().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        journal.recovery().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(journal.record(&JournalRecord::started(1)).is_err());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn oversized_journals_and_records_are_rejected_not_truncated() {
    let dir = tempdir("oversized");
    let path = dir.join("runs.jsonl");
    let record = line(&JournalRecord::started(1));
    let mut data = Vec::new();
    while data.len() <= MAX_JOURNAL_BYTES as usize {
        data.extend_from_slice(record.as_bytes());
        data.push(b'\n');
    }
    fs::write(&path, &data).unwrap();
    assert_eq!(
        JsonlJournal::new(Some(path.clone()))
            .scan()
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    // The streaming reader bounds each record, not just the total.
    fs::write(&path, format!("{}\n", " ".repeat(1024 * 1024 + 1))).unwrap();
    assert_eq!(
        JsonlJournal::new(Some(path)).recovery().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn blank_lines_are_skipped_identically_by_both_readers() {
    // Regression: vertical tab is whitespace for `str::trim` but not for
    // `u8::is_ascii_whitespace`, so the two readers disagreed on damage.
    let dir = tempdir("blank-lines");
    let path = dir.join("runs.jsonl");
    fs::write(&path, b"\n\x0b\n\x0c\n").unwrap();
    let journal = JsonlJournal::new(Some(path));
    let scan = journal.scan().unwrap();
    assert!(scan.records.is_empty());
    assert_eq!(scan.corrupt_lines, 0);
    let recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(recovery.corrupt_lines, scan.corrupt_lines);
    assert!(recovery.is_clean());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn directory_sync_accepts_a_directory_and_rejects_a_file() {
    let dir = tempdir("dir-sync");
    sync_directory(&dir).unwrap();
    // Directory sync is a no-op off Unix, so only Unix can reject a path.
    #[cfg(unix)]
    assert!(sync_directory(&dir.join("does-not-exist")).is_err());
    let _ = fs::remove_dir_all(dir);
}
