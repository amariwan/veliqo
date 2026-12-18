use super::disk_delta;

#[test]
fn disk_delta_preserves_unknown_and_reset_counters() {
    assert_eq!(disk_delta(Some(100), Some(140)), Some(40));
    assert_eq!(disk_delta(Some(100), Some(90)), None);
    assert_eq!(disk_delta(None, Some(140)), None);
    assert_eq!(disk_delta(Some(100), None), None);
}
