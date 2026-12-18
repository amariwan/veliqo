use super::*;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

const NOW: u64 = 100 * 24 * 60 * 60;
const DAY: u64 = 24 * 60 * 60;

fn evidence(accessed: Option<u64>, modified: Option<u64>, changed: Option<u64>) -> AccessEvidence {
    AccessEvidence {
        accessed: accessed.map(at),
        modified: modified.map(at),
        changed: changed.map(at),
        now: at(NOW),
    }
}

#[test]
fn recent_access_or_modification_is_hot() {
    let recent = classify(&evidence(
        Some(NOW - 60),
        Some(NOW - DAY * 10),
        Some(NOW - DAY * 2),
    ));
    assert_eq!(recent.class, WorkloadClass::Hot);
    let written = classify(&evidence(
        Some(NOW - DAY * 10),
        Some(NOW - 60),
        Some(NOW - 60),
    ));
    assert_eq!(written.class, WorkloadClass::Hot);
}

#[test]
fn old_timestamps_do_not_prove_inactivity() {
    let old = NOW - DAY * 40;
    let result = classify(&evidence(Some(old), Some(old), Some(old)));
    assert_eq!(result.class, WorkloadClass::Unknown);
    // A recent metadata change (for example a permission change) is activity.
    let result = classify(&evidence(Some(old), Some(old), Some(NOW - DAY)));
    assert_eq!(result.class, WorkloadClass::Warm);
}

#[test]
fn cold_requires_complete_consistent_read_history() {
    let old = NOW - DAY * 40;
    let evidence = evidence(Some(old), Some(old), Some(old));
    let mut history = ReadHistory {
        file_id: FileId { volume: 1, file: 2 },
        observed_since: at(old),
        last_read: None,
        reads_last_day: 0,
        reads_last_month: 0,
    };
    let id = Some(history.file_id);
    assert_eq!(
        classify_with_history(&evidence, id, Some(&history)).class,
        WorkloadClass::Cold
    );
    assert_eq!(
        classify_with_history(&evidence, None, Some(&history)).class,
        WorkloadClass::Unknown
    );
    history.observed_since = at(NOW - DAY);
    assert_eq!(
        classify_with_history(&evidence, id, Some(&history)).class,
        WorkloadClass::Unknown
    );
    history.last_read = Some(at(NOW - 60));
    history.reads_last_day = 1;
    history.reads_last_month = 1;
    assert_eq!(
        classify_with_history(&evidence, id, Some(&history)).class,
        WorkloadClass::Hot
    );
    history.reads_last_month = 0;
    assert_eq!(
        classify_with_history(&evidence, id, Some(&history)).class,
        WorkloadClass::Unknown
    );
}

#[test]
fn unreliable_or_missing_times_stay_unknown() {
    assert_eq!(
        classify(&evidence(None, Some(NOW), Some(NOW + 60))).class,
        WorkloadClass::Hot
    );
    assert_eq!(
        classify(&evidence(None, Some(NOW), Some(NOW))).class,
        WorkloadClass::Hot
    );
    assert_eq!(
        classify(&evidence(Some(NOW + 60), Some(NOW), Some(NOW))).class,
        WorkloadClass::Unknown
    );
    // A write after the last recorded access may hide reads under relatime.
    let old = NOW - DAY * 40;
    assert_eq!(
        classify(&evidence(Some(old - DAY), Some(old), Some(old))).class,
        WorkloadClass::Unknown
    );
    assert_eq!(
        classify(&evidence(Some(old), Some(old), None)).class,
        WorkloadClass::Unknown
    );
}

#[test]
fn names_round_trip_for_policy_documents() {
    for class in [
        WorkloadClass::Hot,
        WorkloadClass::Warm,
        WorkloadClass::Cold,
        WorkloadClass::Unknown,
    ] {
        assert_eq!(WorkloadClass::parse(class.as_str()), Some(class));
        assert_eq!(class.to_string(), class.as_str());
    }
    assert_eq!(WorkloadClass::parse("HOT"), Some(WorkloadClass::Hot));
    assert_eq!(WorkloadClass::parse("frozen"), None);
    assert_eq!(WorkloadClass::default(), WorkloadClass::Unknown);
}
