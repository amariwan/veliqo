use super::*;
#[test]
fn nvme_units_and_missing_values_are_preserved() {
    let json = serde_json::json!({"nvme_smart_health_information_log":
            {"percentage_used": 103, "data_units_written": 10}, "smart_status": {"passed": true}});
    let health = parse_health(&json, Path::new("/dev/disk1")).unwrap();
    assert_eq!(health.host_written_bytes, Some(5_120_000));
    assert_eq!(health.percentage_used, Some(103));
    assert!(parse_health(&serde_json::json!({}), Path::new("/dev/disk1")).is_none());
}
