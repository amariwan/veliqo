use super::*;
use veliqo_persistence::Recovery;

fn tempdir(name: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-portable-journal-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn event(outcome: MutationOutcome) -> MutationEvent<'static> {
    MutationEvent {
        action: MutationAction::Deduplicate,
        source: Some(std::path::Path::new("/source")),
        target: std::path::Path::new("/target"),
        bytes: 4096,
        outcome,
    }
}

#[test]
fn an_unsettled_operation_is_recovery_information() {
    let dir = tempdir("in-flight");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    journal.record(&JournalRecord::started(1)).unwrap();
    let mut observer = JournalObserver { journal: &journal };
    observer.observe(event(MutationOutcome::Started)).unwrap();

    let recovery = Recovery::inspect(&journal).unwrap();
    assert_eq!(recovery.unfinished_run, Some(JournalRecord::started(1)));
    assert_eq!(recovery.in_flight.len(), 1);
    let operation = &recovery.in_flight[0];
    assert_eq!(operation.action, JournalAction::Deduplicate);
    assert_eq!(operation.target, "/target");
    assert_eq!(operation.source.as_deref(), Some("/source"));
    assert_eq!(operation.bytes, 4096);

    observer.observe(event(MutationOutcome::Completed)).unwrap();
    let recovery = Recovery::inspect(&journal).unwrap();
    assert!(recovery.in_flight.is_empty());
    // The run itself is still unfinished: operation records never end it.
    assert!(recovery.unfinished_run.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_operation_is_settled() {
    let dir = tempdir("failed");
    let journal = JsonlJournal::new(Some(dir.join("runs.jsonl")));
    let mut observer = JournalObserver { journal: &journal };
    observer.observe(event(MutationOutcome::Started)).unwrap();
    observer.observe(event(MutationOutcome::Failed)).unwrap();
    assert!(Recovery::inspect(&journal).unwrap().in_flight.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
