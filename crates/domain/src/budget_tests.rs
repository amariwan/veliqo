use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};

#[test]
fn limits_reject_invalid_reservations_and_waits_cancel() {
    assert!(Budget::new(0, 1).is_err());
    assert!(Budget::new(1, 0).is_err());
    let budget = Budget::new(8, 1).unwrap();
    assert!(budget.reserve_memory(9, &|| false).is_err());
    let _memory = budget.reserve_memory(8, &|| false).unwrap();
    let _read = budget.reserve_read(&|| false).unwrap();
    assert_eq!(
        budget.reserve_memory(1, &|| true).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        budget.reserve_read(&|| true).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn concurrent_work_never_exceeds_budgets_and_releases_guards() {
    let budget = Arc::new(Budget::new(16, 2).unwrap());
    let barrier = Arc::new(Barrier::new(8));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let budget = &budget;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..5 {
                    let _memory = budget.reserve_memory(8, &|| false).unwrap();
                    let _read = budget.reserve_read(&|| false).unwrap();
                    let usage = budget.usage().unwrap();
                    assert!(usage.memory_bytes <= 16 && usage.reads <= 2);
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        }
    });
    let usage = budget.usage().unwrap();
    assert_eq!((usage.memory_bytes, usage.reads), (0, 0));
    assert!(usage.peak_memory_bytes <= 16 && usage.peak_reads <= 2);
}

#[test]
fn blocked_waiters_observe_cancellation() {
    let budget = Budget::new(1, 1).unwrap();
    let _read = budget.reserve_read(&|| false).unwrap();
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            budget
                .reserve_read(&|| cancel.load(Ordering::Relaxed))
                .err()
                .unwrap()
                .kind()
        });
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(task.join().unwrap(), io::ErrorKind::Interrupted);
    });
}
