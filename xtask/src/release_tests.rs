use super::*;
#[test]
fn rejects_unsafe_archive_paths() {
    for name in ["../secret", "/etc/passwd", "C:\\file", "a/../b"] {
        assert!(!safe_archive_name(name));
    }
    assert!(safe_archive_name("veliqo-x/veliqo"));
}
#[test]
fn report_requires_independence_and_https() {
    let mut report = json!({"reviewer":"reviewer", "independent":true, "report_url":"https://example.org/report", "report_sha256":"a".repeat(64)});
    assert!(report_valid(&report));
    report["report_url"] = json!(["https://user", "@example.org/report"].concat());
    assert!(!report_valid(&report));
}
