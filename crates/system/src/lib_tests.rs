use super::*;

#[test]
fn unavailable_space_is_reported() {
    let mut skipped = Vec::new();
    assert_eq!(record_free_space(Ok(42), "before run", &mut skipped), 42);
    assert!(skipped.is_empty());

    let error = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
    assert_eq!(record_free_space(Err(error), "after run", &mut skipped), 0);
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].reason_code, ReasonCode::IoError);
    assert!(skipped[0].message.contains("after run unavailable: denied"));
}
