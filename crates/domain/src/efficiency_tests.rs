use super::*;
#[test]
fn unavailable_and_zero_denominators_stay_unavailable() {
    let mut report = EfficiencyReport {
        accounted_reduction_bytes: Some(100),
        process_cpu_seconds: Some(2.0),
        submitted_payload_bytes: Some(0),
        ..Default::default()
    };
    report.finish_ratios(10, 0);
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
        report.finish_ratios(u64::MAX, 0);
        assert_eq!(report.accounted_bytes_per_cpu_second, None);
        assert_eq!(report.scanned_logical_bytes_per_second, None);
    }
}

#[test]
fn scan_throughput_uses_discovery_time_even_for_short_or_empty_scans() {
    let mut report = EfficiencyReport {
        wall_seconds: 2.0,
        optimized_logical_bytes: Some(1_000),
        ..Default::default()
    };
    report.finish_ratios(1_000, 250_000);
    assert_eq!(report.scanned_logical_bytes_per_second, Some(4_000_000.0));
    assert_eq!(report.optimization_bytes_per_second, Some(500.0));

    report.finish_ratios(0, 250_000);
    assert_eq!(report.scanned_logical_bytes_per_second, Some(0.0));
    report.finish_ratios(0, 0);
    assert_eq!(report.scanned_logical_bytes_per_second, None);
}
