use super::*;

#[test]
fn abi_and_range_validation() {
    assert_eq!(size_of::<SearchKey>(), 104);
    assert_eq!(size_of::<SearchArgs>(), 4096);
    let mut ranges = Vec::new();
    assert!(append_range(&mut ranges, 0, 4));
    assert!(append_range(&mut ranges, 4, 8));
    assert!(!append_range(&mut ranges, 7, 9));
    assert_eq!(ranges, vec![(0, 8)]);
    assert_eq!(finish(&BTreeMap::new(), &ranges, &[]).unwrap(), None);
}
