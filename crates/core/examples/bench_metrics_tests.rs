use super::*;

#[test]
fn metrics_use_interval_counters_and_process_peak() {
    let before = Snapshot {
        cpu_time: Some(Duration::from_secs(10)),
        process_peak_rss_bytes: Some(100),
        read_operations: Some(40),
        write_operations: Some(5),
    };
    let after = Snapshot {
        cpu_time: Some(Duration::from_secs(12)),
        process_peak_rss_bytes: Some(150),
        read_operations: Some(45),
        write_operations: Some(8),
    };
    let metrics = metrics_between(Duration::from_secs(1), &before, &after);
    assert_eq!(metrics.cpu_utilization(), Some(200.0));
    assert_eq!(metrics.process_peak_rss_bytes, Some(150));
    assert_eq!(metrics.read_operations, Some(5));
    assert_eq!(metrics.write_operations, Some(3));
}
