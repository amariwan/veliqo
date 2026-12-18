use super::*;
#[test]
fn unavailable_and_zero_denominators_stay_unavailable() {
    let mut report = EfficiencyReport {
        accounted_reduction_bytes: Some(100),
        process_cpu_seconds: Some(2.0),
        submitted_payload_bytes: Some(0),
        ..Default::default()
    };
    report.finish_ratios(10);
    assert_eq!(report.accounted_bytes_per_cpu_second, Some(50.0));
    assert_eq!(report.accounted_bytes_per_submitted_byte, None);
    assert_eq!(report.accounted_bytes_per_package_joule, None);
    assert_eq!(report.scanned_logical_bytes_per_second, None);
}

#[test]
fn unrepresentable_ratios_remain_unavailable() {
    for cost in [f64::from_bits(1), f64::NAN, f64::INFINITY, -1.0, 0.0] {
        let mut report = EfficiencyReport {
            accounted_reduction_bytes: Some(u64::MAX),
            process_cpu_seconds: Some(cost),
            wall_seconds: cost,
            ..Default::default()
        };
        report.finish_ratios(u64::MAX);
        assert_eq!(report.accounted_bytes_per_cpu_second, None);
        assert_eq!(report.scanned_logical_bytes_per_second, None);
    }
}
