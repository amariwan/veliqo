use super::*;

#[test]
fn managed_workloads_include_only_registered_descendants() {
    let processes =
        "1 0 launchd\n10 1 cargo\n11 10 cargo-mutants\n12 11 cargo\n20 1 cargo\n21 20 rustc";
    let managed = managed_processes(processes, BTreeSet::from([10]));
    assert_eq!(managed, BTreeSet::from([10, 11, 12]));
}

#[test]
fn scoped_evidence_tracks_only_declared_inputs() -> Result<()> {
    let reg: Registry = toml::from_str(include_str!("../../verification/core-sdk.toml"))?;
    validate_sources(&reg)?;
    let job = reg
        .jobs
        .iter()
        .find(|j| j.id == "mutations")
        .ok_or("missing job")?;
    let paths = job_sources(&reg, job)?;
    let temp = tempfile::tempdir()?;
    let domain = temp.path().join("crates/domain");
    let sdk = temp.path().join("crates/veliqo");
    fs::create_dir_all(&domain)?;
    fs::create_dir_all(&sdk)?;
    fs::write(domain.join("lib.rs"), "first")?;
    fs::write(sdk.join("bench.rs"), "first")?;
    let first = source_digest(temp.path(), &paths)?;
    fs::write(sdk.join("bench.rs"), "second")?;
    assert_eq!(first, source_digest(temp.path(), &paths)?);
    fs::write(domain.join("lib.rs"), "second")?;
    assert_ne!(first, source_digest(temp.path(), &paths)?);
    let second = source_digest(temp.path(), &paths)?;
    fs::create_dir_all(temp.path().join("verification"))?;
    fs::write(temp.path().join(REGISTRY), "changed registry")?;
    assert_eq!(second, source_digest(temp.path(), &paths)?);
    Ok(())
}

#[test]
fn scopes_cannot_escape_the_full_revision() -> Result<()> {
    let mut reg: Registry = toml::from_str(include_str!("../../verification/core-sdk.toml"))?;
    reg.scopes.insert("bad".into(), vec!["crates/other".into()]);
    assert!(validate_sources(&reg).is_err());
    reg.scopes
        .insert("bad".into(), vec!["crates/domain/../other".into()]);
    assert!(validate_sources(&reg).is_err());
    Ok(())
}

#[test]
fn new_local_dependencies_require_scope_updates() -> Result<()> {
    let reg: Registry = toml::from_str(include_str!("../../verification/core-sdk.toml"))?;
    let root = Path::new("/workspace");
    let packages = vec![MetadataPackage {
        manifest_path: root.join("crates/domain/Cargo.toml"),
        dependencies: vec![MetadataDependency {
            path: Some(root.join("crates/core")),
        }],
    }];
    assert!(validate_scope_dependencies(&reg, root, &packages).is_err());
    Ok(())
}

#[test]
fn identifies_only_coordinator_wrappers_in_the_parent_chain() {
    let processes = "9 4 xtask coordinator\n4 2 cargo run\n2 1 zsh\n1 0 launchd\n8 1 cargo test";
    let parents = ancestors(processes, 9);
    assert!(parents.contains(&4));
    assert!(!parents.contains(&8));
    assert!(coordinator_wrapper(
        "cargo",
        &["run", "--package", "xtask", "--", "coordinator", "run"]
    ));
    assert!(!coordinator_wrapper(
        "cargo",
        &["test", "--package", "xtask"]
    ));
    assert!(!coordinator_wrapper("xtask", &["coordinator", "run"]));
}

// Persisting coordinator state requires Unix file locking and directory sync.
#[cfg(unix)]
#[test]
fn repeated_blockers_keep_the_same_attempt() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let job = Job {
        scope: None,
        id: "test".into(),
        command: vec!["cargo".into(), "test".into()],
        probe: None,
        cpu: 1,
        memory_mib: 1,
        disk_mib: 1,
        io_slots: 1,
        priority: 50,
        timeout_seconds: 1,
        min_tests: 0,
        required_tests: Vec::new(),
        required_output: Vec::new(),
        min_proofs: 0,
        min_mutants: 0,
        exclusive: false,
        directories: Vec::new(),
    };
    let rev = Revision {
        head: "head".into(),
        source_sha256: "source".into(),
        toolchain: "rust".into(),
        host: "host".into(),
    };
    blocked(&job, &rev, dir.path(), "busy".into())?;
    blocked(&job, &rev, dir.path(), "busy".into())?;
    let k = key(&job, &rev)?;
    assert_eq!(load(dir.path())?.records[&k].attempt, 1);
    blocked(&job, &rev, dir.path(), "different blocker".into())?;
    assert_eq!(load(dir.path())?.records[&k].attempt, 2);
    Ok(())
}

#[cfg(not(unix))]
#[test]
fn coordinator_refuses_to_write_without_supported_locking() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Lock::acquire(dir.path()).is_err());
    assert!(!dir.path().join("state.json").exists());
}

#[test]
fn rejects_escape_and_detects_overlapping_claims() {
    assert!(!owned_scope("crates/core/../cli"));
    assert!(!owned_scope("crates/core/./src/lib.rs"));
    assert!(!owned_scope("crates/core//src/lib.rs"));
    assert!(!owned_scope("crates/core/src/"));
    assert!(!owned_scope("/crates/core"));
    assert!(!owned_scope("docs/RELEASING.md"));
    assert!(owned_scope("crates/cli/src/main.rs"));
    assert!(owned_scope("crates/core/src/lib.rs"));
    assert!(overlaps("crates/core", "crates/core/src/lib.rs"));
    assert!(overlaps("crates/core/src/Lib.rs", "crates/core/src/lib.rs"));
    assert!(!overlaps("crates/core", "crates/core-extra"));
}

#[test]
fn detects_overlapping_cargo_tests() {
    assert!(overlapping_tests(
        &["test", "-p", "veliqo-domain"],
        &["test", "--no-run", "--package=veliqo-domain@0.0.1"]
    ));
    assert!(overlapping_tests(
        &["test", "--workspace"],
        &["test", "-p", "veliqo"]
    ));
    assert!(!overlapping_tests(
        &["test", "-p", "veliqo-domain"],
        &["test", "-p", "veliqo-persistence"]
    ));
    assert!(!overlapping_tests(&["clippy"], &["test"]));
}

#[test]
fn distinguishes_independent_workspaces_without_ignoring_overrides() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir_all(first.join("member"))?;
    fs::create_dir_all(&second)?;
    fs::write(first.join("Cargo.toml"), "[workspace]\n")?;
    fs::write(second.join("Cargo.toml"), "[workspace]\n")?;
    assert!(!separate_workspace(
        Some(&first),
        Some(&first.join("member")),
        &["test"]
    ));
    assert!(separate_workspace(Some(&first), Some(&second), &["test"]));
    let manifest = second.join("Cargo.toml");
    let manifest = manifest.to_str().ok_or("non-UTF-8 test path")?;
    assert!(separate_workspace(
        Some(&first),
        None,
        &["test", "--manifest-path", manifest]
    ));
    let same = first.join("Cargo.toml");
    let same = same.to_str().ok_or("non-UTF-8 test path")?;
    assert!(!separate_workspace(
        Some(&first),
        Some(&second),
        &["test", "--manifest-path", same]
    ));
    let override_arg = format!("--manifest-path={manifest}");
    assert!(separate_workspace(
        Some(&first),
        None,
        &["test", &override_arg]
    ));
    assert!(!separate_workspace(
        Some(&first),
        Some(&second),
        &["test", "--manifest-path", "other/Cargo.toml"]
    ));
    assert!(!separate_workspace(Some(&first), None, &["test"]));
    Ok(())
}

#[test]
fn detects_external_tools_with_different_flags() {
    assert!(external_tool_conflict(
        "mutations",
        "cargo-mutants",
        &["mutants", "--jobs", "4"]
    ));
    assert!(external_tool_conflict(
        "kani-core",
        "kani-driver",
        &["--harness", "one"]
    ));
    assert!(external_tool_conflict(
        "fuzz-safety",
        "cargo-fuzz",
        &["fuzz", "run", "safety_certificate", "--", "-runs=1"]
    ));
    assert!(external_tool_conflict(
        "fuzz-safety",
        "cargo-fuzz",
        &["fuzz", "run", "--fuzz-dir", "project", "safety_certificate"]
    ));
    assert!(!external_tool_conflict(
        "fuzz-safety",
        "cargo-fuzz",
        &["fuzz", "run", "journal_recovery"]
    ));
}

#[test]
fn checkpoints_are_shared_across_snapshots_and_reject_links() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let reg: Registry = toml::from_str(&fs::read_to_string(crate::util::root().join(REGISTRY))?)?;
    let job = reg
        .jobs
        .iter()
        .find(|job| job.id == "mutations")
        .ok_or("missing mutations")?;
    let key = "a".repeat(64);
    let mut first = effective_command(job, &key)?;
    persistent_outputs(job, &key, temp.path(), &mut first)?;
    let mut second = effective_command(job, &key)?;
    persistent_outputs(job, &key, temp.path(), &mut second)?;
    assert_eq!(first, second);
    assert!(
        first.contains(
            &temp
                .path()
                .join("artifacts")
                .join(&key)
                .join("mutations")
                .to_string_lossy()
                .into_owned()
        )
    );
    #[cfg(unix)]
    {
        let other = "b".repeat(64);
        std::os::unix::fs::symlink(temp.path(), temp.path().join("artifacts").join(&other))?;
        let mut command = effective_command(job, &other)?;
        assert!(persistent_outputs(job, &other, temp.path(), &mut command).is_err());
    }
    Ok(())
}

#[test]
fn exclusive_benchmarks_wait_for_external_verification() {
    assert!(verification_load("cargo-mutants", &["mutants"]));
    assert!(verification_load("cargo", &["test", "--workspace"]));
    assert!(verification_load("java", &["-jar", "tla.jar"]));
    assert!(!verification_load(
        "cargo",
        &["xtask", "coordinator", "run"]
    ));
    assert!(external_benchmark(
        "cargo",
        &["run", "--release", "--example", "bench_incremental"]
    ));
    assert!(external_benchmark("bench_incremental", &[]));
    assert!(external_benchmark("bench_resources", &[]));
    assert!(external_benchmark(
        "cargo",
        &["run", "--example", "bench_native_access"]
    ));
    assert!(!external_benchmark("cargo", &["test"]));
}

#[test]
fn requires_positive_proof_and_output_evidence() -> Result<()> {
    let job = Job {
        scope: None,
        id: "proof".into(),
        command: vec!["cargo".into()],
        probe: None,
        cpu: 1,
        memory_mib: 1,
        disk_mib: 1,
        io_slots: 1,
        priority: 50,
        timeout_seconds: 1,
        min_tests: 0,
        required_tests: Vec::new(),
        required_output: vec!["VERIFICATION:- SUCCESSFUL".into()],
        min_proofs: 1,
        min_mutants: 0,
        exclusive: false,
        directories: Vec::new(),
    };
    let temp = tempfile::NamedTempFile::new()?;
    fs::write(
        temp.path(),
        "VERIFICATION:- SUCCESSFUL\nComplete - 0 successfully verified harnesses, 0 failures, 0 total.\n",
    )?;
    assert!(!check_output(temp.path(), &job)?);
    fs::write(
        temp.path(),
        "VERIFICATION:- SUCCESSFUL\nComplete - 1 successfully verified harnesses, 0 failures, 1 total.\n",
    )?;
    assert!(check_output(temp.path(), &job)?);
    Ok(())
}

#[test]
fn mutation_checkpoints_are_revision_scoped() -> Result<()> {
    let job = Job {
        scope: None,
        id: "mutations".into(),
        command: vec![
            "cargo".into(),
            "mutants".into(),
            "--output".into(),
            "target/core-sdk-mutants".into(),
        ],
        probe: None,
        cpu: 1,
        memory_mib: 1,
        disk_mib: 1,
        io_slots: 1,
        priority: 50,
        timeout_seconds: 1,
        min_tests: 0,
        required_tests: Vec::new(),
        required_output: Vec::new(),
        min_proofs: 0,
        min_mutants: 1,
        exclusive: false,
        directories: Vec::new(),
    };
    let first = effective_command(&job, "revision-a")?;
    let second = effective_command(&job, "revision-b")?;
    assert_ne!(first, second);
    assert!(first.contains(&"--iterate".into()));
    let temp = tempfile::NamedTempFile::new()?;
    fs::write(temp.path(), "Found 0 mutants to test.\n")?;
    assert!(!check_output(temp.path(), &job)?);
    fs::write(
        temp.path(),
        "Iteration excludes 5 previously caught or unviable mutants\nFound 0 mutants to test.\n",
    )?;
    assert!(check_output(temp.path(), &job)?);
    Ok(())
}

#[test]
fn attestation_requires_matching_revision_and_intact_evidence() {
    let req = Requirement {
        id: "native".into(),
        acceptance: "native recovery".into(),
        jobs: vec!["journal".into()],
        manual: Some("review native evidence".into()),
    };
    let mut rev = Revision {
        head: "head".into(),
        source_sha256: "source".into(),
        toolchain: "rust".into(),
        host: "host".into(),
    };
    let artifact = r#"{"schema":1,"requirement":"native","head":"head","source_sha256":"source","result":"passed","evidence":"reviewed report"}"#.to_owned();
    let mut record = Attestation {
        reviewer: "reviewer".into(),
        artifact_sha256: sha256(artifact.as_bytes()),
        artifact,
    };
    assert!(valid_attestation(&record, &req, &rev));
    rev.source_sha256 = "changed".into();
    assert!(!valid_attestation(&record, &req, &rev));
    rev.source_sha256 = "source".into();
    record.artifact.push(' ');
    assert!(!valid_attestation(&record, &req, &rev));
}

#[test]
fn hashes_untracked_additions_and_deletions() -> Result<()> {
    fn digest(path: &Path) -> Result<String> {
        let mut h = Sha256::new();
        hash_path(path, Path::new("src"), &mut h)?;
        Ok(hex(&h.finalize()))
    }
    let temp = tempfile::tempdir()?;
    fs::create_dir(temp.path().join("src"))?;
    let empty = digest(temp.path())?;
    fs::write(temp.path().join("src/new.rs"), b"one")?;
    let added = digest(temp.path())?;
    assert_ne!(empty, added);
    fs::write(temp.path().join("src/new.rs"), b"two")?;
    assert_ne!(added, digest(temp.path())?);
    fs::remove_file(temp.path().join("src/new.rs"))?;
    assert_eq!(empty, digest(temp.path())?);
    Ok(())
}

#[test]
fn abandoned_checkpoints_never_pass() {
    let revision = Revision {
        head: "head".into(),
        source_sha256: "source".into(),
        toolchain: "rust".into(),
        host: "host".into(),
    };
    let mut state = State {
        schema: 1,
        ..State::default()
    };
    state.records.insert(
        "key".into(),
        Record {
            job: "test".into(),
            command: vec!["test".into()],
            revision,
            outcome: Outcome::Running,
            owner_pid: Some(0),
            child_pid: Some(0),
            cpu: 1,
            memory_mib: 1,
            disk_mib: 1,
            io_slots: 1,
            exclusive: false,
            attempt: 1,
            log: None,
            detail: String::new(),
        },
    );
    assert!(recover(&mut state));
    assert_eq!(state.records["key"].outcome, Outcome::Interrupted);
    assert!(!recover(&mut state));
}

#[test]
fn revision_is_part_of_deduplication_key() -> Result<()> {
    let mut job = Job {
        scope: None,
        id: "one".into(),
        command: vec!["cargo".into(), "test".into()],
        probe: None,
        cpu: 1,
        memory_mib: 1,
        disk_mib: 1,
        io_slots: 1,
        priority: 50,
        timeout_seconds: 1,
        min_tests: 0,
        required_tests: Vec::new(),
        required_output: Vec::new(),
        min_proofs: 0,
        min_mutants: 0,
        exclusive: false,
        directories: Vec::new(),
    };
    let mut rev = Revision {
        head: "head".into(),
        source_sha256: "a".into(),
        toolchain: "rust".into(),
        host: "host".into(),
    };
    let first = key(&job, &rev)?;
    rev.source_sha256 = "b".into();
    assert_ne!(first, key(&job, &rev)?);
    assert!(!tools_conflict(&job, &job));
    job.exclusive = true;
    assert!(tools_conflict(&job, &job));
    job.exclusive = false;
    job.id = "kani-domain".into();
    assert!(tools_conflict(&job, &job));
    Ok(())
}
