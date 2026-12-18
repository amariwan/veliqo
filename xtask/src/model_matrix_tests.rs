use super::*;
#[test]
fn checks_match_legacy_contract() {
    assert!(check("structured", "prefix {\"status\":\"ok\",\"count\":3}").0);
    assert!(!check("structured", "{\"status\":\"ok\",\"count\":2}").0);
    assert!(check("instruction", "\x60ORANGE.\x60").0);
    assert!(check("architecture", "B").0);
    assert!(!check("architecture", "A or B").0);
    assert!(check("security", "Reject path traversal").0);
    assert!(!check("security", "Reject input").0);
}
