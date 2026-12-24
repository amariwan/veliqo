use super::*;

#[test]
fn capture_options_stop_before_the_command_separator() {
    let args = [
        "--name".to_owned(),
        "benchmark".to_owned(),
        "--output".to_owned(),
        "target/evidence".to_owned(),
        "--".to_owned(),
        "cargo".to_owned(),
        "xtask".to_owned(),
        "benchmark".to_owned(),
        "trust".to_owned(),
        "--output".to_owned(),
        "target/evidence/result.json".to_owned(),
    ];
    let boundary = args.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(
        option(&args[..boundary], "--output"),
        Some("target/evidence")
    );
}

#[test]
fn rejects_unsafe_archive_paths() {
    for name in ["../secret", "/etc/passwd", "C:\\file", "a/../b"] {
        assert!(!safe_archive_name(name));
    }
    assert!(safe_archive_name("veliqo-x/veliqo"));
}

#[test]
fn distribution_archive_allows_the_public_changelog() {
    assert!(inspect_member("veliqo-cli/CHANGELOG.md", b"Release notes\n").is_ok());
    assert!(inspect_member("veliqo-cli/other.txt", b"Release notes\n").is_err());
}
#[test]
fn report_requires_independence_and_https() {
    let mut report = json!({"reviewer":"reviewer", "independent":true, "report_url":"https://example.org/report", "report_sha256":"a".repeat(64)});
    assert!(report_valid(&report));
    report["report_url"] = json!(["https://user", "@example.org/report"].concat());
    assert!(!report_valid(&report));
}
