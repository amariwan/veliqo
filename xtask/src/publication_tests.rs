use super::*;
#[test]
fn policy_rejects_private_and_traversal() {
    for name in [
        ".publication/rc/file",
        ".agents/skills/a/SKILL.md",
        "../Cargo.toml",
        "/Cargo.toml",
        "crates/core/src/../../secret",
    ] {
        assert!(!public(name), "{name}");
    }
    assert!(public("xtask/src/main.rs"));
    assert!(public("crates/domain/src/lib.rs"));
    assert!(public("verification/core-sdk-missions.toml"));
    assert!(public("verification/vce-01.3-source-manifest.json"));
    assert!(public("scripts/verify_linux_filesystems.sh"));
    assert!(public("veliqo-brand/horizontal-dark.svg"));
    assert!(!public("veliqo-brand/private.svg"));
    for evidence in [
        "scan-workloads.json",
        "budgets.json",
        "forecast.json",
        "chunking.txt",
        "native-access.txt",
        "working-list-sources.sha256",
    ] {
        assert!(public(&format!("docs/mission/{evidence}")));
    }
    assert!(!public("docs/mission/private.json"));
}
#[test]
fn index_classification_distinguishes_public_and_internal() {
    // Internal: tracked in the public repository, never in release archives.
    for name in [
        ".agents/skills/testing/SKILL.md",
        ".agents/evals/fixtures/task-crate/src/lib.rs",
        ".codex/config.toml",
        "AGENTS.md",
        "crates/apfs/AGENTS.md",
        "crates/engine/AGENTS.md",
        "verification/history/vce-01.2-schema4/vce-01.2.json",
        "verification/history/vce-01.2-schema4/manifest.json",
    ] {
        assert!(internal(name), "{name}");
        assert!(!public(name), "{name}");
    }
    // Public corrections from the index review.
    for name in [
        "CHANGELOG.md",
        "ROADMAP.md",
        ".github/actions/setup-rust/action.yml",
        "docs/mission/core-sdk-resource-benchmarks.json",
        "verification/vce-01.3-mutations.json",
        "verification/core-sdk-missions.toml",
    ] {
        assert!(public(name), "{name}");
        assert!(!internal(name), "{name}");
    }
    // Unclassified files stay review-required in both senses.
    for name in [".env", "random/thing.txt", "verification/unknown.json"] {
        assert!(!public(name), "{name}");
        assert!(!internal(name), "{name}");
    }
}

#[test]
fn manifest_binding_reads_sealed_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
    let entry = Entry {
        path: "a.txt".into(),
        mode: "100644".into(),
        bytes: 5,
        sha256: sha256(b"hello"),
    };
    let source = digest(std::slice::from_ref(&entry));
    let manifest = Manifest {
        schema: 2,
        release: "v0.0.1".into(),
        policy: "test".into(),
        file_count: 1,
        bytes: 5,
        source_sha256: source.clone(),
        revision: Some("rev".into()),
        files: vec![entry],
        excluded: vec![],
        note: "test".into(),
    };
    let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    std::fs::write(dir.path().join("RELEASE_MANIFEST.json"), &bytes).unwrap();
    std::fs::write(
        dir.path().join(".release-candidate"),
        format!("{source}\n{}\n", sha256(&bytes)),
    )
    .unwrap();
    assert_eq!(
        manifest_binding_at(dir.path()).unwrap(),
        Some((source.clone(), sha256(&bytes)))
    );
    std::fs::write(dir.path().join("a.txt"), b"changed").unwrap();
    assert!(manifest_binding_at(dir.path()).is_err());
    let plain = tempfile::tempdir().unwrap();
    assert_eq!(manifest_binding_at(plain.path()).unwrap(), None);
}

#[test]
fn detects_secrets_without_exposing_values() {
    let token = ["ghp_", &"a".repeat(30)].concat();
    assert_eq!(inspect("test", token.as_bytes()), ["GitHub token"]);
    assert!(inspect("test", b"ordinary text").is_empty());
}

#[test]
fn release_scanner_allows_only_the_cargo_dist_example_path() {
    let generated = [
        b"    # * early-bound: export PATH=\"/home/".as_slice(),
        b"myuser/.myapp:$PATH\"\n",
    ]
    .concat();
    assert!(sensitive(&generated).is_empty());
    let personal = [
        b"    export PATH=\"/home/".as_slice(),
        b"alice/.myapp:$PATH\"\n",
    ]
    .concat();
    assert_eq!(sensitive(&personal), ["personal path"]);
    assert!(inspect("xtask/src/publication.rs", include_bytes!("publication.rs")).is_empty());
    assert!(
        inspect(
            "xtask/src/publication_tests.rs",
            include_bytes!("publication_tests.rs")
        )
        .is_empty()
    );
}
#[test]
fn indexed_snapshot_requires_matching_metadata_and_blobs() {
    let hash = sha256(b"example");
    let files = vec![Entry {
        path: "Cargo.toml".into(),
        mode: "100644".into(),
        bytes: 7,
        sha256: hash.clone(),
    }];
    let source = digest(&files);
    let manifest = Manifest {
        schema: 1,
        release: "v0.0.1".into(),
        policy: "xtask/src/publication.rs".into(),
        file_count: 1,
        bytes: 7,
        source_sha256: source.clone(),
        revision: None,
        files,
        excluded: Vec::new(),
        note: String::new(),
    };
    let mut indexed = BTreeMap::from([("Cargo.toml".into(), ("100644".into(), hash, 7))]);
    let generated = BTreeMap::from([
        (
            "RELEASE_MANIFEST.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        ),
        (
            ".release-candidate".into(),
            format!("{source}\n").into_bytes(),
        ),
    ]);
    assert!(validate_index_snapshot(&indexed, &generated).is_ok());
    indexed.get_mut("Cargo.toml").unwrap().2 = 8;
    assert!(validate_index_snapshot(&indexed, &generated).is_err());
    assert!(
        validate_index_snapshot(
            &indexed,
            &BTreeMap::from([(".release-candidate".into(), b"invalid".to_vec()),])
        )
        .is_err()
    );
}
#[test]
fn public_logs_remove_host_paths() {
    let log = public_log(
        concat!(
            "/Users/",
            "example/work/a /Users/",
            "example/tool /private/var/folders/ab/c/T/file"
        )
        .as_bytes(),
        Path::new(concat!("/Users/", "example/work")),
        Some(Path::new(concat!("/Users/", "example"))),
        Path::new("/tmp/example"),
    );
    assert_eq!(log, b"$WORKSPACE/a $HOME/tool $TEMP");
}
#[cfg(unix)]
#[test]
fn mutation_copy_is_writable_and_preserves_the_candidate() {
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("Cargo.toml"), b"example").unwrap();
    let files = vec![Entry {
        path: "Cargo.toml".into(),
        mode: "100644".into(),
        bytes: 7,
        sha256: sha256(b"example"),
    }];
    let hash = digest(&files);
    let manifest = Manifest {
        schema: 2,
        release: "v0.0.1".into(),
        policy: "test".into(),
        file_count: 1,
        bytes: 7,
        source_sha256: hash.clone(),
        revision: None,
        files,
        excluded: Vec::new(),
        note: String::new(),
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    std::fs::write(source.path().join("RELEASE_MANIFEST.json"), &manifest_bytes).unwrap();
    std::fs::write(
        source.path().join(".release-candidate"),
        format!("{hash}\n{}\n", sha256(&manifest_bytes)),
    )
    .unwrap();
    copy_for_mutation(source.path(), destination.path()).unwrap();
    assert!(copy_for_mutation(source.path(), destination.path()).is_err());
    std::fs::write(destination.path().join("Cargo.toml"), b"mutated").unwrap();
    assert_eq!(
        std::fs::read(source.path().join("Cargo.toml")).unwrap(),
        b"example"
    );
    verify_snapshot(source.path()).unwrap();
    let mut changed_manifest: Manifest = serde_json::from_slice(&manifest_bytes).unwrap();
    changed_manifest.revision = Some("changed".into());
    std::fs::write(
        source.path().join("RELEASE_MANIFEST.json"),
        serde_json::to_vec(&changed_manifest).unwrap(),
    )
    .unwrap();
    assert!(verify_snapshot(source.path()).is_err());
    std::fs::write(source.path().join("RELEASE_MANIFEST.json"), manifest_bytes).unwrap();
    std::fs::write(source.path().join("Cargo.toml"), b"changed").unwrap();
    assert!(copy_for_mutation(source.path(), tempfile::tempdir().unwrap().path()).is_err());
}
#[cfg(unix)]
#[test]
fn does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("real"), b"x").unwrap();
    symlink("real", dir.path().join("link")).unwrap();
    assert!(read_at(dir.path(), "link").is_err());
}
