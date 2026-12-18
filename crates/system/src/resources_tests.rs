use super::*;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn process_usage_reports_a_monotonic_high_water_mark() {
    let before = process_usage().expect("native process usage");
    let after = process_usage().expect("native process usage");
    assert!(before.peak_resident_bytes > 0);
    assert!(after.peak_resident_bytes >= before.peak_resident_bytes);
}

#[cfg(target_os = "linux")]
#[test]
fn missing_or_invalid_io_counters_remain_unknown() {
    let input = "rchar: 123\nread_bytes: 4096\nwrite_bytes: invalid\n";
    assert_eq!(io_counter(input, "read_bytes:"), Some(4096));
    assert_eq!(io_counter(input, "write_bytes:"), None);
    assert_eq!(io_counter(input, "cancelled_write_bytes:"), None);
}

#[test]
fn sample_reports_parallelism() {
    let snapshot = sample(&std::env::temp_dir());
    assert!(snapshot.parallelism.unwrap_or(0) >= 1);
    if let Some(load) = snapshot.load_average {
        assert!(load >= 0.0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_memory_is_available() {
    assert!(available_memory().unwrap_or(0) > 0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_memory_is_available() {
    assert!(available_memory().unwrap_or(0) > 0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_reports_native_power_and_thermal_state() {
    assert!(low_power_mode().is_some());
    assert!(matches!(
        thermal_level().as_deref(),
        Some("nominal" | "fair" | "serious" | "critical")
    ));
}
