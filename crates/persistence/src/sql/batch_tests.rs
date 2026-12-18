use super::*;

#[test]
fn shapes_are_bounded_and_reused() {
    assert!(chunks_batch(0).is_none());
    assert!(chunks_batch(257).is_none());
    assert!(identity_batch(0, false).is_none());
    assert!(identity_batch(513, false).is_none());
    for count in 1..=512 {
        let (sql, capacity) = identity_batch(count, true).unwrap();
        assert!(capacity >= count && capacity <= 512);
        assert!(std::ptr::eq(
            sql.as_ptr(),
            identity_batch(capacity, true).unwrap().0.as_ptr()
        ));
    }
    for count in 1..=256 {
        let (sql, capacity) = chunks_batch(count).unwrap();
        assert!(capacity >= count && capacity <= 256);
        assert!(std::ptr::eq(
            sql.as_ptr(),
            chunks_batch(capacity).unwrap().0.as_ptr()
        ));
    }
}
