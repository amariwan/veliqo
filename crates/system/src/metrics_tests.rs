use super::*;
#[test]
fn rejects_reset_and_hotplug() {
    let map = |name: &str, value| BTreeMap::from([(name.to_owned(), value)]);
    assert!(device_delta(Some(map("a", 9)), Some(map("a", 8))).is_none());
    assert!(device_delta(Some(map("a", 9)), Some(map("b", 10))).is_none());
    assert_eq!(
        device_delta(Some(map("a", 9)), Some(map("a", 12))).unwrap()[0].host_written_bytes,
        3
    );
}
