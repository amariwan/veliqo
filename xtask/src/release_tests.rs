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
fn release_tags_distinguish_stable_and_prerelease_tiers() {
    // Exact tag: stable tier, full attestation gate applies.
    assert!(valid_release_tag("v0.0.1", "0.0.1"));
    // Prerelease tags: early-development/public-alpha tier.
    assert!(valid_release_tag("v0.0.1-alpha.1", "0.0.1"));
    assert!(valid_release_tag("v0.0.1-rc.2", "0.0.1"));
    assert!(!valid_release_tag("v0.0.1-", "0.0.1"));
    assert!(!valid_release_tag("v0.0.2", "0.0.1"));
    assert!(!valid_release_tag("v0.0.1-alpha_1", "0.0.1"));
    assert!(!valid_release_tag("v0.0.1 ", "0.0.1"));
    assert!(!valid_release_tag("0.0.1", "0.0.1"));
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
fn consumer_manifest_patches_packaged_sdk_crates() -> Result<()> {
    let patches = vec![
        (
            "veliqo".to_owned(),
            std::path::PathBuf::from("/tmp/archives/veliqo-0.0.1"),
        ),
        (
            "veliqo-core".to_owned(),
            std::path::PathBuf::from("/tmp/archives/veliqo-core-0.0.1"),
        ),
    ];
    let manifest = consumer_manifest("0.0.1", &patches)?;
    assert!(manifest.contains("veliqo = \"0.0.1\""));
    assert!(manifest.contains("[patch.crates-io]"));
    assert!(manifest.contains("\"veliqo-core\" = { path = "));
    let parsed: toml::Value = toml::from_str(&manifest)?;
    assert_eq!(
        parsed["package"]["name"].as_str(),
        Some("veliqo-external-consumer")
    );
    assert_eq!(
        parsed["patch"]["crates-io"]["veliqo"]["path"].as_str(),
        Some("/tmp/archives/veliqo-0.0.1")
    );
    Ok(())
}

#[test]
fn report_requires_independence_and_https() {
    let mut report = json!({"reviewer":"reviewer", "independent":true, "report_url":"https://example.org/report", "report_sha256":"a".repeat(64)});
    assert!(report_valid(&report));
    report["report_url"] = json!(["https://user", "@example.org/report"].concat());
    assert!(!report_valid(&report));
}
