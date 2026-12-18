use super::*;
use std::{
    fs::Metadata,
    io,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use veliqo_core::portable::FileEntry;
use veliqo_domain::filesystem::{Capabilities, FileStamp};

struct Backend {
    support: Support,
    calls: AtomicUsize,
}

impl FilesystemBackend for Backend {
    fn capabilities(&self, _: &Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "test".into(),
            deduplication: self.support,
            compression: Support::Unsupported,
        })
    }

    fn stamp(&self, _: &Metadata) -> FileStamp {
        unreachable!("test supplies stamps directly")
    }

    fn supports_direct_deduplication(&self) -> bool {
        true
    }

    fn deduplicate(
        &self,
        _: (&Path, &FileStamp),
        _: (&Path, &FileStamp),
    ) -> io::Result<Deduplication> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Deduplication::Shared { bytes: 4 })
    }
}

fn input() -> (Scan, Plan) {
    let stamp = FileStamp {
        id: None,
        length: 4,
        modified: None,
        change: None,
    };
    let files = ["a", "b"]
        .into_iter()
        .map(|path| FileEntry {
            path: path.into(),
            stamp: stamp.clone(),
        })
        .collect();
    (
        Scan {
            files,
            ..Default::default()
        },
        Plan {
            groups: vec![vec![0, 1]],
            ..Default::default()
        },
    )
}

#[test]
fn unsupported_and_conditional_dry_run_never_mutate() {
    let (scan, plan) = input();
    for support in [Support::Unsupported, Support::Conditional] {
        let backend = Backend {
            support,
            calls: AtomicUsize::new(0),
        };
        let result = execute(&scan, &plan, &backend, true, &|| false);
        assert_eq!(result.shared_files, 0);
        assert_eq!(result.skipped + result.conditional, 1);
        assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn a_hand_built_plan_cannot_mutate_protected_files() {
    let (mut scan, plan) = input();
    scan.files[1].path = "data.sqlite".into();
    assert_eq!(
        validate_plan(&scan, &plan),
        Err(InvalidPlan::ProtectedFile { index: 1 })
    );
}

#[test]
fn native_dry_run_never_reports_actual_sharing() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let result = execute(&scan, &plan, &backend, true, &|| false);
    assert_eq!(result.shared_files, 0);
    assert_eq!(result.shared_bytes, 0);
    assert_eq!(result.simulated_files, 1);
    assert_eq!(result.simulated_bytes, 4);
    assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn native_execution_obeys_cancellation() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Conditional,
        calls: AtomicUsize::new(0),
    };
    assert_eq!(
        execute(&scan, &plan, &backend, false, &|| true).shared_files,
        0
    );
    assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        execute(&scan, &plan, &backend, false, &|| false).shared_bytes,
        4
    );
    assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn outcomes_map_to_consistent_counters() {
    let mut execution = Execution::default();
    execution.record(Outcome::Shared { bytes: 10 });
    execution.record(Outcome::Simulated { bytes: 7 });
    execution.record(Outcome::Partial { bytes: 3 });
    execution.record(Outcome::Different);
    execution.record(Outcome::Changed);
    execution.record(Outcome::Unsupported);
    execution.record(Outcome::Conditional);
    execution.record(Outcome::IoError);
    assert_eq!(execution.shared_files, 2);
    assert_eq!(execution.shared_bytes, 13);
    assert_eq!(execution.simulated_files, 1);
    assert_eq!(execution.simulated_bytes, 7);
    assert_eq!(execution.partial_files, 1);
    assert_eq!(execution.changed, 2);
    assert_eq!(execution.skipped, 1);
    assert_eq!(execution.conditional, 1);
    assert_eq!(execution.io_errors, 1);
}

#[test]
fn progress_reports_every_target() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Conditional,
        calls: AtomicUsize::new(0),
    };
    let mut events = Vec::new();
    {
        let mut sink = |event| events.push(event);
        execute_with_progress(&scan, &plan, &backend, true, &|| false, &mut sink);
    }
    assert_eq!(
        events,
        vec![ProgressEvent::ExecutionProgress {
            completed: 1,
            total: 1
        }]
    );
}

#[test]
fn invalid_plan_never_executes_even_its_valid_prefix() {
    let (scan, mut plan) = input();
    plan.groups.push(vec![usize::MAX, 0]);
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let mut events = Vec::new();
    let error = {
        let mut sink = |event| events.push(event);
        execute_checked_with_progress(&scan, &plan, &backend, false, &|| false, &mut sink)
            .expect_err("invalid plan must be rejected")
    };
    assert_eq!(
        error,
        InvalidPlan::UnknownFile {
            group: 1,
            index: usize::MAX
        }
    );
    assert!(events.is_empty());
    assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
    let legacy = execute(&scan, &plan, &backend, false, &|| false);
    assert_eq!(legacy.io_errors, 1);
    assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn cancellation_mid_plan_stops_remaining_targets() {
    let stamp = FileStamp {
        id: None,
        length: 4,
        modified: None,
        change: None,
    };
    let files = ["a", "b", "c"]
        .into_iter()
        .map(|path| FileEntry {
            path: path.into(),
            stamp: stamp.clone(),
        })
        .collect();
    let scan = Scan {
        files,
        ..Default::default()
    };
    let plan = Plan {
        groups: vec![vec![0, 1, 2]],
        ..Default::default()
    };
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let checks = AtomicUsize::new(0);
    // The first check passes, the second reports cancellation.
    let cancelled = || checks.fetch_add(1, Ordering::Relaxed) >= 1;
    let result = execute(&scan, &plan, &backend, false, &cancelled);
    assert_eq!(result.shared_files, 1);
    assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn rejects_invalid_indices_lengths_and_duplicate_paths() {
    let (mut scan, mut plan) = input();
    plan.groups = vec![vec![0, usize::MAX]];
    assert_eq!(
        validate_plan(&scan, &plan),
        Err(InvalidPlan::UnknownFile {
            group: 0,
            index: usize::MAX
        })
    );
    plan.groups = vec![vec![0]];
    assert_eq!(
        validate_plan(&scan, &plan),
        Err(InvalidPlan::GroupTooSmall { group: 0 })
    );
    plan.groups = vec![vec![0, 1]];
    scan.files[1].stamp.length = 5;
    assert_eq!(
        validate_plan(&scan, &plan),
        Err(InvalidPlan::DifferentLengths { group: 0 })
    );
    scan.files[1].stamp.length = 4;
    scan.files[1].path = scan.files[0].path.clone();
    assert_eq!(
        validate_plan(&scan, &plan),
        Err(InvalidPlan::RepeatedFile { group: 0, index: 1 })
    );
}

#[derive(Default)]
struct RecordingObserver {
    events: Vec<(MutationOutcome, String)>,
    fail: bool,
}

impl MutationObserver for RecordingObserver {
    fn observe(&mut self, event: MutationEvent<'_>) -> io::Result<()> {
        self.events
            .push((event.outcome, event.target.display().to_string()));
        if self.fail {
            Err(io::Error::other("journal unavailable"))
        } else {
            Ok(())
        }
    }
}

fn execute_with_observer(
    scan: &Scan,
    plan: &Plan,
    backend: &Backend,
    dry_run: bool,
    cancelled: &impl Fn() -> bool,
    observer: &mut impl MutationObserver,
) -> Execution {
    execute_checked_with_progress_and_observer(
        scan,
        plan,
        backend,
        dry_run,
        cancelled,
        &mut NoProgress,
        observer,
    )
    .unwrap()
}

#[test]
fn observer_sees_each_mutation_before_and_after() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let mut observer = RecordingObserver::default();
    let result = execute_with_observer(&scan, &plan, &backend, false, &|| false, &mut observer);
    assert_eq!(result.shared_files, 1);
    assert_eq!(result.journal_errors, 0);
    assert_eq!(
        observer.events,
        vec![
            (MutationOutcome::Started, "b".into()),
            (MutationOutcome::Completed, "b".into()),
        ]
    );
}

#[test]
fn a_failing_start_record_prevents_mutation() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let mut observer = RecordingObserver {
        fail: true,
        ..Default::default()
    };
    let result = execute_with_observer(&scan, &plan, &backend, false, &|| false, &mut observer);
    assert_eq!(result.shared_bytes, 0);
    assert_eq!(result.journal_errors, 1);
    assert_eq!(backend.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn a_dry_run_reports_no_mutation_to_the_observer() {
    let (scan, plan) = input();
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let mut observer = RecordingObserver::default();
    let result = execute_with_observer(&scan, &plan, &backend, true, &|| false, &mut observer);
    assert_eq!(result.simulated_files, 1);
    assert!(observer.events.is_empty());
}

struct CancelAfterFirst {
    outcomes: Vec<MutationOutcome>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl MutationObserver for CancelAfterFirst {
    fn observe(&mut self, event: MutationEvent<'_>) -> io::Result<()> {
        self.outcomes.push(event.outcome);
        if event.outcome == MutationOutcome::Completed {
            self.cancelled.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[test]
fn cancellation_between_targets_leaves_no_open_operation() {
    let stamp = FileStamp {
        id: None,
        length: 4,
        modified: None,
        change: None,
    };
    let files = ["a", "b", "c"]
        .into_iter()
        .map(|path| FileEntry {
            path: path.into(),
            stamp: stamp.clone(),
        })
        .collect();
    let scan = Scan {
        files,
        ..Default::default()
    };
    let plan = Plan {
        groups: vec![vec![0, 1, 2]],
        ..Default::default()
    };
    let backend = Backend {
        support: Support::Native,
        calls: AtomicUsize::new(0),
    };
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut observer = CancelAfterFirst {
        outcomes: Vec::new(),
        cancelled: cancelled.clone(),
    };
    let result = execute_with_observer(
        &scan,
        &plan,
        &backend,
        false,
        &|| cancelled.load(Ordering::Relaxed),
        &mut observer,
    );
    assert_eq!(result.shared_files, 1);
    assert_eq!(
        observer.outcomes,
        vec![MutationOutcome::Started, MutationOutcome::Completed]
    );
    assert_eq!(backend.calls.load(Ordering::Relaxed), 1);
}
