use super::*;

#[test]
fn invalid_parameters_are_rejected() {
    assert_eq!(clone_plan(4096, 0, 1 << 30), None);
    assert_eq!(clone_plan(4096, 3, 1 << 30), None);
    assert_eq!(clone_plan(4096, 4096, 0), None);
    assert_eq!(clone_plan(4096, 8192, 4096), None);
}

#[test]
fn short_files_are_all_tail() {
    let plan = clone_plan(4095, 4096, 1 << 30).unwrap();
    assert!(plan.requests.is_empty());
    assert_eq!(plan.tail_offset, 0);
    assert_eq!(plan.tail_length, 4095);
    let empty = clone_plan(0, 4096, 1 << 30).unwrap();
    assert_eq!(empty, ClonePlan::default());
}

#[test]
fn prefix_is_aligned_and_bounded() {
    let alignment = 4096;
    let max = 1 << 20;
    let total = 3 * max + 12345;
    let plan = clone_plan(total, alignment, max).unwrap();
    let mut expected_offset = 0;
    for request in &plan.requests {
        assert_eq!(request.offset, expected_offset);
        assert_eq!(request.offset % alignment, 0);
        assert_eq!(request.length % alignment, 0);
        assert!(request.length <= max && request.length > 0);
        expected_offset += request.length;
    }
    assert_eq!(plan.tail_offset, expected_offset);
    assert_eq!(plan.tail_offset % alignment, 0);
    assert_eq!(plan.tail_length, total - plan.tail_offset);
    assert!(plan.tail_length < alignment);
}

#[test]
fn exact_multiple_has_no_tail() {
    let plan = clone_plan(2 << 30, 65536, 1 << 30).unwrap();
    assert_eq!(plan.requests.len(), 2);
    assert_eq!(plan.tail_length, 0);
    assert_eq!(plan.tail_offset, 2 << 30);
}
