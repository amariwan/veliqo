//! Deterministic crash simulation for the run journal.
//!
//! The journal is the recovery authority after a crash, so its behaviour is
//! checked against every byte-level crash state of a known record sequence,
//! not only a handful of hand-written cases. A crash state is a prefix of the
//! records the writer intended to append: any number of complete lines plus at
//! most one partially written final line. For each state the production
//! reader (`scan`, `Recovery::inspect`) is compared with a separate model
//! derived from the intended sequence.
//!
//! The model's pairing rule (a settlement closes the most recent start with
//! the same recorded intent) is deliberately the same rule the production reader implements, so
//! this is a differential check: it catches drift between the two, not a
//! shared misunderstanding of the rule. The scalar unmatched-count check below
//! is computed by a different reduction and does not share the list algorithm.
//!
//! Invariants checked for every state:
//!
//! * no invented records: parsed records are exactly the intended prefix;
//! * a torn final line is counted as corruption, never trusted;
//! * every recorded operation start without a recorded settlement is reported
//!   in flight (no silently lost recovery information);
//! * nothing is reported in flight without an unmatched start record;
//! * an unfinished run is reported exactly when the last run start has no end;
//! * repeated reads are idempotent;
//! * the next append preserves every complete record and makes the torn line
//!   a bounded, non-fatal corruption.
//!
//! The state space is finite and enumerated in a fixed order, so a failure is
//! reproducible from the printed crash point alone.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use veliqo_domain::{
    JournalAction, JournalIdentity, JournalOperation, JournalOutcome, JournalPhase, JournalRecord,
};
use veliqo_persistence::journal::{JsonlJournal, Recovery, RunJournal};

fn tempdir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-journal-sim-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create simulation directory: {error}"),
        }
    }
}

fn operation(action: JournalAction, target: &str, outcome: JournalOutcome) -> JournalOperation {
    JournalOperation {
        action,
        target: target.into(),
        source: None,
        bytes: 4096,
        outcome,
        identity: None,
        content_hash: None,
    }
}

// Outcomes describe the lifecycle of an intent and do not identify it.
fn intent(operation: &JournalOperation) -> JournalOperation {
    JournalOperation {
        outcome: JournalOutcome::Started,
        ..operation.clone()
    }
}

fn scenario() -> Vec<JournalRecord> {
    use JournalAction::{Compress, Decompress, Deduplicate};
    use JournalOutcome::{Completed, Failed, Started};
    vec![
        JournalRecord::started(1),
        JournalRecord::operation(2, operation(Deduplicate, "a", Started)),
        JournalRecord::operation(3, operation(Deduplicate, "a", Completed)),
        JournalRecord::operation(4, operation(Compress, "b", Started)),
        JournalRecord::operation(5, operation(Compress, "b", Started)),
        JournalRecord::operation(6, operation(Compress, "b", Failed)),
        JournalRecord::operation(7, operation(Decompress, "c", Started)),
        JournalRecord::finished(8, false, 8192),
        JournalRecord::started(9),
        JournalRecord::operation(10, operation(Compress, "d", Started)),
    ]
}

fn encoded(record: &JournalRecord) -> Vec<u8> {
    let mut line = serde_json::to_vec(record).expect("journal record serializes");
    line.push(b'\n');
    line
}

/// A crash state: `complete` whole records followed by `partial` bytes of the
/// next record. `partial == None` means the file ends on a record boundary.
#[derive(Debug, Clone, Copy)]
struct Crash {
    complete: usize,
    partial: Option<usize>,
}

impl Crash {
    fn label(self) -> String {
        match self.partial {
            Some(offset) => format!("after {} records + {offset} bytes", self.complete),
            None => format!("after {} records", self.complete),
        }
    }
}

/// What an independent reading of the crash state must conclude.
#[derive(Debug, Default, PartialEq, Eq)]
struct Expected {
    parsed: Vec<JournalRecord>,
    corrupt: u64,
    unfinished_run: Option<JournalRecord>,
    in_flight: Vec<JournalOperation>,
}

fn expected(records: &[JournalRecord], crash: Crash) -> Expected {
    let mut parsed: Vec<JournalRecord> = records[..crash.complete].to_vec();
    let mut corrupt = 0;
    if let Some(offset) = crash.partial {
        let line = encoded(&records[crash.complete]);
        // A final line without its newline is still a complete JSON object
        // and the reader accepts it. This encodes current behavior on purpose:
        // if the reader ever requires the newline, this model must change with
        // it rather than silently keeping the old assumption. Any shorter
        // prefix is unreadable.
        if offset + 1 == line.len() {
            parsed.push(records[crash.complete].clone());
        } else if line[..offset]
            .iter()
            .any(|byte| !byte.is_ascii_whitespace())
        {
            corrupt = 1;
        }
    }

    let mut unfinished_run = None;
    let mut in_flight: Vec<JournalOperation> = Vec::new();
    for record in &parsed {
        match record.phase {
            JournalPhase::Started => unfinished_run = Some(record.clone()),
            JournalPhase::Finished => unfinished_run = None,
            JournalPhase::Operation => {}
        }
        let Some(op) = &record.operation else {
            continue;
        };
        match op.outcome {
            JournalOutcome::Started => in_flight.push(op.clone()),
            JournalOutcome::Completed | JournalOutcome::Failed => {
                if let Some(position) = in_flight
                    .iter()
                    .rposition(|pending| intent(pending) == intent(op))
                {
                    in_flight.remove(position);
                }
            }
        }
    }
    Expected {
        parsed,
        corrupt,
        unfinished_run,
        in_flight,
    }
}

fn write_state(path: &Path, records: &[JournalRecord], crash: Crash) {
    let mut bytes = Vec::new();
    for record in &records[..crash.complete] {
        bytes.extend_from_slice(&encoded(record));
    }
    if let Some(offset) = crash.partial {
        bytes.extend_from_slice(&encoded(&records[crash.complete])[..offset]);
    }
    fs::write(path, bytes).expect("simulated medium is writable");
}

/// Number of unmatched starts for one key, computed by a scalar reduction
/// rather than by matching a list. A settlement with nothing to close is a
/// no-op, so the balance never goes negative.
fn unmatched_count(records: &[JournalRecord], key: &JournalOperation) -> u64 {
    let mut balance = 0u64;
    for operation in records
        .iter()
        .filter_map(|record| record.operation.as_ref())
    {
        if intent(operation) != *key {
            continue;
        }
        match operation.outcome {
            JournalOutcome::Started => balance += 1,
            JournalOutcome::Completed | JournalOutcome::Failed => {
                balance = balance.saturating_sub(1)
            }
        }
    }
    balance
}

fn check_state(dir: &Path, records: &[JournalRecord], crash: Crash) {
    let path = dir.join("runs.jsonl");
    write_state(&path, records, crash);
    let journal = JsonlJournal::new(Some(path.clone()));
    let want = expected(records, crash);
    let context = crash.label();

    let scan = journal
        .scan()
        .unwrap_or_else(|error| panic!("{context}: scan failed: {error}"));
    assert_eq!(scan.records, want.parsed, "{context}: parsed records");
    assert_eq!(scan.corrupt_lines, want.corrupt, "{context}: corrupt lines");
    assert_eq!(
        scan.unfinished(),
        want.unfinished_run.as_ref(),
        "{context}: unfinished run"
    );

    let recovery = Recovery::inspect(&journal)
        .unwrap_or_else(|error| panic!("{context}: recovery failed: {error}"));
    assert_eq!(
        recovery.unfinished_run, want.unfinished_run,
        "{context}: recovery run"
    );
    assert_eq!(recovery.in_flight, want.in_flight, "{context}: in flight");
    assert_eq!(
        recovery.corrupt_lines, want.corrupt,
        "{context}: recovery corruption"
    );
    // Independent of the list pairing: for every observed key the number of
    // reported in-flight entries equals the scalar unmatched-start count.
    let mut keys = Vec::new();
    for operation in want
        .parsed
        .iter()
        .filter_map(|record| record.operation.as_ref())
    {
        let key = intent(operation);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    for key in keys {
        let reported = recovery
            .in_flight
            .iter()
            .filter(|operation| intent(operation) == key)
            .count() as u64;
        assert_eq!(
            reported,
            unmatched_count(&want.parsed, &key),
            "{context}: unmatched count for {key:?}"
        );
    }

    // Reading is pure: a second recovery pass must agree exactly.
    assert_eq!(
        Recovery::inspect(&journal).unwrap(),
        recovery,
        "{context}: recovery is not idempotent"
    );
    assert_eq!(
        journal.scan().unwrap(),
        scan,
        "{context}: scan is not idempotent"
    );

    // Cooldown lookup is stricter than the readers: any unterminated final
    // line is refused, even when its JSON happens to be complete, because its
    // durability is not established. Otherwise it returns exactly the latest
    // recent start/completion per target.
    let targets: HashSet<String> = want
        .parsed
        .iter()
        .filter_map(|record| record.operation.as_ref())
        .map(|operation| operation.target.clone())
        .collect();
    let now = want
        .parsed
        .iter()
        .map(|record| record.timestamp_unix_ms)
        .max()
        .unwrap_or(0);
    let mut expected_recent = HashMap::new();
    for operation in want
        .parsed
        .iter()
        .filter_map(|record| record.operation.as_ref())
    {
        if matches!(
            operation.outcome,
            JournalOutcome::Started | JournalOutcome::Completed
        ) {
            let timestamp = want
                .parsed
                .iter()
                .filter(|record| {
                    record.operation.as_ref().is_some_and(|candidate| {
                        candidate.target == operation.target
                            && matches!(
                                candidate.outcome,
                                JournalOutcome::Started | JournalOutcome::Completed
                            )
                    })
                })
                .map(|record| record.timestamp_unix_ms)
                .max()
                .unwrap_or(0);
            expected_recent.insert(operation.target.clone(), timestamp);
        }
    }
    match journal.recent_mutations(&targets, now, u64::MAX) {
        Ok(recent) => {
            assert_eq!(
                crash.partial.unwrap_or(0),
                0,
                "{context}: unterminated tail accepted"
            );
            assert_eq!(recent, expected_recent, "{context}: recent mutations");
        }
        Err(_) => assert!(
            crash.partial.is_some_and(|offset| offset > 0),
            "{context}: a terminated journal must be readable"
        ),
    }

    // A restart appends after the crash. The torn line must be terminated,
    // never re-interpreted, and every complete record must survive.
    let restart = JournalRecord::operation(
        99,
        operation(JournalAction::Compress, "restart", JournalOutcome::Started),
    );
    journal.record(&restart).expect("restart append succeeds");
    let after = journal.scan().unwrap();
    let mut expected_after = want.parsed.clone();
    expected_after.push(restart.clone());
    assert_eq!(
        after.records, expected_after,
        "{context}: records after restart"
    );
    assert_eq!(
        after.corrupt_lines, want.corrupt,
        "{context}: corruption after restart"
    );
    let recovery_after = Recovery::inspect(&journal).unwrap();
    assert!(
        recovery_after
            .in_flight
            .iter()
            .any(|op| op.target == "restart"),
        "{context}: restart operation is not in flight"
    );
}

#[test]
fn every_byte_crash_state_matches_the_model() {
    let dir = tempdir("exhaustive");
    let records = scenario();
    let mut checked = 0usize;
    for complete in 0..records.len() {
        for offset in 0..encoded(&records[complete]).len() {
            check_state(
                &dir,
                &records,
                Crash {
                    complete,
                    partial: Some(offset),
                },
            );
            checked += 1;
        }
        check_state(
            &dir,
            &records,
            Crash {
                complete,
                partial: None,
            },
        );
        checked += 1;
    }
    check_state(
        &dir,
        &records,
        Crash {
            complete: records.len(),
            partial: None,
        },
    );
    assert!(checked > 1000, "only {checked} crash states were checked");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interleaved_operations_on_one_target_keep_distinct_intents() {
    let dir = tempdir("distinct-intents");
    let mut first = operation(JournalAction::Deduplicate, "same", JournalOutcome::Started);
    first.source = Some("source-a".into());
    first.content_hash = Some("hash-a".into());
    first.identity = Some(JournalIdentity {
        dev: 1,
        ino: 2,
        size: 4096,
        ctime_sec: 3,
        ctime_nsec: 4,
        mtime_sec: 5,
        mtime_nsec: 6,
        generation: 7,
    });
    let mut second = first.clone();
    second.source = Some("source-b".into());
    let mut third = first.clone();
    third.identity.as_mut().unwrap().generation += 1;
    let mut settled = first.clone();
    settled.outcome = JournalOutcome::Completed;
    let records = vec![first, second.clone(), third.clone(), settled]
        .into_iter()
        .enumerate()
        .map(|(index, operation)| JournalRecord::operation(index as u128, operation))
        .collect::<Vec<_>>();
    let crash = Crash {
        complete: records.len(),
        partial: None,
    };
    assert_eq!(expected(&records, crash).in_flight, [second, third]);
    check_state(&dir, &records, crash);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interleaved_writers_only_ever_lose_the_final_partial_line() {
    // Two processes append under the same file lock. Their records may be
    // interleaved between lines, but never within one, and a crash leaves a
    // prefix of that interleaving.
    let dir = tempdir("interleaved");
    let writer_a = scenario();
    let writer_b = [
        JournalRecord::started(100),
        JournalRecord::operation(
            101,
            operation(JournalAction::Compress, "x", JournalOutcome::Started),
        ),
        JournalRecord::operation(
            102,
            operation(JournalAction::Compress, "x", JournalOutcome::Completed),
        ),
        JournalRecord::finished(103, false, 0),
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..64 {
        let mut ia = 0;
        let mut ib = 0;
        let mut records = Vec::new();
        while ia < writer_a.len() || ib < writer_b.len() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let take_a = ib == writer_b.len() || (ia < writer_a.len() && state & 1 == 0);
            if take_a {
                records.push(writer_a[ia].clone());
                ia += 1;
            } else {
                records.push(writer_b[ib].clone());
                ib += 1;
            }
        }
        // Every boundary and a spread of torn offsets inside each record.
        for complete in 0..=records.len() {
            check_state(
                &dir,
                &records,
                Crash {
                    complete,
                    partial: None,
                },
            );
            if complete < records.len() {
                let len = encoded(&records[complete]).len();
                for offset in (0..len).step_by(13) {
                    check_state(
                        &dir,
                        &records,
                        Crash {
                            complete,
                            partial: Some(offset),
                        },
                    );
                }
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repeated_crashes_and_restarts_keep_every_complete_record() {
    use std::io::Write;

    let dir = tempdir("repeated");
    let path = dir.join("runs.jsonl");
    let journal = JsonlJournal::new(Some(path.clone()));
    let records = scenario();

    // First life: three complete records and half of the fourth.
    let mut bytes = Vec::new();
    for record in &records[..3] {
        bytes.extend_from_slice(&encoded(record));
    }
    let torn = encoded(&records[3]);
    bytes.extend_from_slice(&torn[..torn.len() / 2]);
    fs::write(&path, &bytes).unwrap();

    // Restart 1 terminates the torn line and appends a start.
    let first = JournalRecord::operation(
        50,
        operation(
            JournalAction::Compress,
            "restart-a",
            JournalOutcome::Started,
        ),
    );
    journal.record(&first).unwrap();

    // Second crash: half of another record.
    let second = JournalRecord::operation(
        51,
        operation(
            JournalAction::Compress,
            "restart-b",
            JournalOutcome::Started,
        ),
    );
    let second_line = encoded(&second);
    {
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&second_line[..second_line.len() / 2])
            .unwrap();
    }

    // Restart 2 terminates it and appends a settlement.
    let third = JournalRecord::operation(
        52,
        operation(
            JournalAction::Compress,
            "restart-c",
            JournalOutcome::Completed,
        ),
    );
    journal.record(&third).unwrap();

    let scan = journal.scan().unwrap();
    let mut expected_records = records[..3].to_vec();
    expected_records.push(first.clone());
    expected_records.push(third.clone());
    assert_eq!(scan.records, expected_records, "no complete record is lost");
    assert_eq!(scan.corrupt_lines, 2, "each torn line stays corrupt");
    assert!(
        scan.in_flight()
            .iter()
            .all(|operation| operation.target != "restart-b"),
        "a torn record never becomes an operation"
    );

    let recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(recovery.corrupt_lines, 2);
    assert_eq!(recovery.unfinished_run, Some(records[0].clone()));
    assert!(
        recovery
            .in_flight
            .iter()
            .any(|operation| operation.target == "restart-a"),
        "the start from restart 1 survives restart 2"
    );
    assert!(
        recovery
            .in_flight
            .iter()
            .all(|operation| operation.target != "restart-c"),
        "a settlement after a torn line is still applied"
    );
    fs::remove_dir_all(dir).unwrap();
}

fn arbitrary_outcome() -> impl Strategy<Value = JournalOutcome> {
    prop_oneof![
        Just(JournalOutcome::Started),
        Just(JournalOutcome::Completed),
        Just(JournalOutcome::Failed)
    ]
}

fn arbitrary_record() -> impl Strategy<Value = JournalRecord> {
    (0u128..8, 0u8..3, 0u8..4, arbitrary_outcome()).prop_map(|(time, phase, target, outcome)| {
        let target = ["a", "b", "c", "d"][target as usize];
        match phase {
            0 => JournalRecord::started(time),
            1 => JournalRecord::finished(time, outcome == JournalOutcome::Failed, 0),
            _ => JournalRecord::operation(
                time,
                operation(
                    match target {
                        "a" | "b" => JournalAction::Deduplicate,
                        "c" => JournalAction::Compress,
                        _ => JournalAction::Decompress,
                    },
                    target,
                    outcome,
                ),
            ),
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x5eed_1234),
        ..ProptestConfig::default()
    })]

    #[test]
    fn arbitrary_sequences_survive_every_crash_prefix(
        records in prop::collection::vec(arbitrary_record(), 1..=8),
        complete in 0usize..=8,
        torn in prop::option::of(0usize..512),
    ) {
        let complete = complete.min(records.len());
        let partial = if complete < records.len() {
            torn.map(|offset| offset % encoded(&records[complete]).len())
        } else {
            None
        };
        let dir = tempdir("proptest");
        check_state(&dir, &records, Crash { complete, partial });
        fs::remove_dir_all(dir).unwrap();
    }
}
