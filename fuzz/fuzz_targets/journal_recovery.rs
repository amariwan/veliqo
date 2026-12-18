#![no_main]
use libfuzzer_sys::fuzz_target;
use veliqo_domain::JournalOutcome;
use veliqo_persistence::journal::{JsonlJournal, Recovery, RunJournal};

// Arbitrary journal bytes must never make the two readers disagree, invent
// recovery information, or trust a line they could not parse.
fuzz_target!(|input: &[u8]| {
    if input.len() > 64 * 1024 {
        return;
    }
    let path = std::env::temp_dir().join(format!("veliqo-fuzz-journal-{}", std::process::id()));
    std::fs::write(&path, input).expect("temporary journal is writable");
    let journal = JsonlJournal::new(Some(path.clone()));

    let scan = journal.scan();
    let recovery = Recovery::inspect(&journal);
    if let (Ok(scan), Ok(recovery)) = (&scan, &recovery) {
        assert_eq!(recovery.corrupt_lines, scan.corrupt_lines);
        assert_eq!(recovery.unfinished_run, scan.unfinished().cloned());

        // Independent model: a start opens an entry, a settlement closes the
        // most recent matching one.
        let mut open = Vec::new();
        for operation in scan.records.iter().filter_map(|record| record.operation.as_ref()) {
            match operation.outcome {
                JournalOutcome::Started => open.push(operation.clone()),
                JournalOutcome::Completed | JournalOutcome::Failed => {
                    if let Some(position) = open.iter().rposition(|pending| {
                        pending.action == operation.action && pending.target == operation.target
                    }) {
                        open.remove(position);
                    }
                }
            }
        }
        assert_eq!(recovery.in_flight, open);

        // Necessary condition, independent of the pairing algorithm: every
        // reported operation has more recorded starts than settlements.
        for operation in &recovery.in_flight {
            let matching = |outcomes: &[JournalOutcome]| {
                scan.records
                    .iter()
                    .filter(|record| {
                        record.operation.as_ref().is_some_and(|candidate| {
                            candidate.action == operation.action
                                && candidate.target == operation.target
                                && outcomes.contains(&candidate.outcome)
                        })
                    })
                    .count()
            };
            assert!(
                matching(&[JournalOutcome::Started])
                    > matching(&[JournalOutcome::Completed, JournalOutcome::Failed])
            );
        }

        // Reading is pure.
        assert_eq!(Recovery::inspect(&journal).unwrap(), *recovery);

        // Cooldown lookup is fail-closed on damage and never invents a recent
        // mutation: every returned target has a parsed in-window record.
        let targets: std::collections::HashSet<String> = scan
            .records
            .iter()
            .filter_map(|record| record.operation.as_ref())
            .map(|operation| operation.target.clone())
            .collect();
        let now = scan
            .records
            .iter()
            .map(|record| record.timestamp_unix_ms)
            .max()
            .unwrap_or(0);
        if !targets.is_empty() {
            match journal.recent_mutations(&targets, now, u64::MAX) {
                Ok(recent) => {
                    for (target, timestamp) in recent {
                        assert!(targets.contains(&target));
                        assert!(
                            scan.records.iter().any(|record| {
                                record.timestamp_unix_ms == timestamp
                                    && record.operation.as_ref().is_some_and(|operation| {
                                        operation.target == target
                                            && matches!(
                                                operation.outcome,
                                                JournalOutcome::Started | JournalOutcome::Completed
                                            )
                                    })
                            }),
                            "invented recent mutation for {target}"
                        );
                    }
                }
                Err(_) => {
                    // Damaged tails are refused rather than guessed.
                }
            }
        }
    } else if scan.is_ok() {
        panic!("recovery failed after a successful scan: {:?}", recovery.err());
    }

    let _ = std::fs::remove_file(&path);
});
