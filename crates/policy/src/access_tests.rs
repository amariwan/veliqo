use super::*;
use veliqo_domain::access::{AccessKind, AccessObservation};

fn file() -> FileFingerprint {
    FileFingerprint {
        id: FileId { volume: 1, file: 2 },
        length: 4096,
        modified: Some((1, 0)),
        change: Some((1, 0)),
    }
}

fn evidence() -> AccessEvidence {
    AccessEvidence {
        accessed: None,
        modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        changed: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        now: SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86400),
    }
}

#[test]
fn partial_samples_protect_activity_but_cannot_prove_coldness() {
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 99 * 86400,
        kind: AccessKind::RandomRead,
        bytes: 42,
    };
    let mut profile = None;
    for _ in 0..3 {
        profile = AccessProfile::observe(profile, event);
    }
    let prediction = predict(&evidence(), Some(file().id), None, profile.as_ref());
    assert_eq!(prediction.state, AccessState::Warm);
    assert_eq!(prediction.pattern, ReadPattern::Random);
    assert_eq!(prediction.decode_tolerance_percent(), 0);
    let stale = predict(
        &AccessEvidence {
            now: SystemTime::UNIX_EPOCH + Duration::from_secs(140 * 86400),
            ..evidence()
        },
        Some(file().id),
        None,
        profile.as_ref(),
    );
    assert_eq!(stale.state, AccessState::Unknown);
    assert_eq!(stale.pattern, ReadPattern::Unknown);
    let future = predict(
        &AccessEvidence {
            now: SystemTime::UNIX_EPOCH + Duration::from_secs(90 * 86400),
            ..evidence()
        },
        Some(file().id),
        None,
        profile.as_ref(),
    );
    assert_eq!(future.state, AccessState::Unknown);
}

#[test]
fn writes_are_protected_even_when_hot_protection_is_disabled() {
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100 * 86400,
        kind: AccessKind::Write,
        bytes: 42,
    };
    let mut profile = None;
    for _ in 0..3 {
        profile = AccessProfile::observe(profile, event);
    }
    let prediction = predict(&evidence(), Some(file().id), None, profile.as_ref());
    assert_eq!(prediction.state, AccessState::WriteIntensive);
    assert!(prediction.protect(false));
    assert_eq!(prediction.decode_tolerance_percent(), 0);
}

#[test]
fn batches_are_bounded_and_failures_fall_back() {
    let input = AccessInput {
        file: Some(file()),
        id: Some(file().id),
        evidence: evidence(),
        history: None,
    };
    let mut calls = 0;
    let (predictions, error) = predict_files(std::iter::repeat_n(input, 2049), |keys| {
        calls += 1;
        assert!(keys.len() <= 1024);
        if calls == 2 {
            return Err(std::io::Error::other("unavailable"));
        }
        Ok(vec![None; keys.len()])
    });
    assert_eq!(calls, 2);
    assert_eq!(predictions.len(), 2049);
    assert!(error.is_some());
    assert!(predictions.iter().all(|p| p.state == AccessState::Unknown));
}

#[test]
fn checks_both_read_patterns_and_never_credits_speedups() {
    let sample = AccessMeasurement {
        random_before_ns: 100,
        random_after_ns: 90,
        sequential_before_ns: 100,
        sequential_after_ns: 120,
    };
    assert!(sample.exceeds_budget(10.0));
    assert!(!sample.exceeds_budget(21.0));
    assert_eq!(sample.extra_sample_ns(), 20);
    let costs = Costs {
        reclaimable_bytes: Some(Observation::measured(1_000_000)),
        ..Default::default()
    };
    assert_eq!(sample.score(costs, Rates::default()).unknown_categories, 7);
}
