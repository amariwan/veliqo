use super::*;
#[test]
fn release_workflow_keeps_tag_gate_before_dist() {
    let workflow = include_str!("../../.github/workflows/release.yml");
    let plan = workflow
        .split("  plan:\n")
        .nth(1)
        .expect("plan job")
        .split("\n  build-local-artifacts:")
        .next()
        .expect("plan job body");
    assert!(plan.contains("needs: release-verification"));
    assert!(plan.contains("needs.release-verification.result == 'success'"));
    let dist = plan
        .find("cargo xtask release dist-repository")
        .expect("dist wrapper");
    assert!(!workflow.contains("scripts/dist_repository.py"));
    assert!(plan.find("--check-tag-only").expect("tag gate") < dist);
    for line in workflow
        .lines()
        .filter(|line| line.contains("release dist-repository --"))
    {
        assert!(line.contains("--allow-dirty"));
    }
}

#[test]
fn validates_repository_and_preserves_manifest() -> Result<()> {
    assert_eq!(
        repository_name(b"[package]\nrepository = \"https://github.com/owner/repo\"\n")?,
        "owner/repo"
    );
    assert!(
        repository_name(b"[package]\nrepository = \"https://example.com/owner/repo\"\n").is_err()
    );
    assert!(repository_url("owner/repo", "https://github.com").is_ok());
    for name in [
        "",
        "owner/../repo",
        "owner/repo\n",
        "https://github.com/x/y",
    ] {
        assert!(repository_url(name, "https://github.com").is_err());
    }
    assert!(repository_url("owner/repo", "https://example.com").is_err());
    let original = b"[package]\r\nname = \"cli\"\r\n";
    let configured = configure(original, "https://github.com/owner/repo")?;
    assert_eq!(
        configured,
        b"[package]\r\nrepository = \"https://github.com/owner/repo\"\r\nname = \"cli\"\r\n"
    );
    assert_eq!(
        configure(&configured, "https://github.com/owner/repo")?,
        configured
    );
    assert!(configure(&configured, "https://github.com/other/repo").is_err());
    assert!(
        configure(
            b"[package]\nrepository = false\n",
            "https://github.com/owner/repo"
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn workspace_repository_is_not_reinjected() -> Result<()> {
    // Regression: injecting `repository = "..."` next to
    // `repository.workspace = true` makes cargo metadata fail with
    // "cannot extend value of type string with a dotted key".
    let inherited = b"[package]\nname = \"cli\"\nrepository.workspace = true\n";
    assert!(uses_workspace_repository(inherited)?);
    assert_eq!(
        configure(inherited, "https://github.com/owner/repo")?,
        inherited
    );
    assert_eq!(
        workspace_repository_url(
            b"[workspace.package]\nrepository = \"https://github.com/owner/repo\"\n"
        )?,
        "https://github.com/owner/repo"
    );
    assert!(
        workspace_repository_url(
            b"[workspace.package]\nrepository = \"https://example.com/owner/repo\"\n"
        )
        .is_err()
    );
    Ok(())
}
