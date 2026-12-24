use super::*;

fn scope(metric: Metric) -> Scope {
    Scope {
        filesystem: "test".into(),
        operation: "compress".into(),
        metric,
    }
}

#[test]
fn missing_and_volume_evidence_never_prove_physical_reclamation() {
    let key = scope(Metric::PhysicalReclamation);
    let mut calibration = Calibration::new(key.clone());
    assert_eq!(calibration.forecast(100).benefit(), None);
    for outcome in [
        Outcome::VolumeDelta(200),
        Outcome::Unknown,
        Outcome::FileAllocation {
            before: 200,
            after: 0,
        },
    ] {
        assert!(calibration.record(&key, 100, outcome));
    }
    assert_eq!(calibration.forecast(100).lower_bound_bytes, None);
    assert_eq!(calibration.forecast(100).missing_samples, 3);
    assert!(!calibration.record(&scope(Metric::FileAllocation), 100, Outcome::Unknown));
}

#[test]
fn worst_observed_error_reduces_the_benefit_without_rounding_up() {
    let key = scope(Metric::FileAllocation);
    let mut calibration = Calibration::new(key.clone());
    for after in [20, 50, 40] {
        calibration.record(&key, 100, Outcome::FileAllocation { before: 100, after });
    }
    let result = calibration.forecast(101);
    assert_eq!(result.lower_bound_bytes, Some(50));
    assert_eq!(result.uncertainty_percent, 51);
    assert!(result.benefit().is_some());
    calibration.record(
        &key,
        100,
        Outcome::FileAllocation {
            before: 100,
            after: 101,
        },
    );
    assert_eq!(calibration.forecast(u64::MAX).lower_bound_bytes, Some(0));
}

#[test]
fn history_is_bounded_and_unknowns_age_out() {
    let key = scope(Metric::PhysicalReclamation);
    let mut calibration = Calibration::new(key.clone());
    calibration.record(&key, 1, Outcome::Unknown);
    for _ in 0..WINDOW {
        calibration.record(&key, 1, Outcome::AttributedPhysical(2));
    }
    let result = calibration.forecast(u64::MAX);
    assert_eq!(result.paired_samples, WINDOW);
    assert_eq!(result.lower_bound_bytes, Some(u64::MAX));
    assert_eq!(result.uncertainty_percent, 0);
}
