use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use veliqo::core::portable;
use veliqo::system::NativeBackend;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

struct Sandbox(PathBuf);

#[test]
fn protected_workloads_are_skipped_even_as_explicit_roots() {
    let dir = Sandbox::new();
    let git = dir.0.join(".git");
    let modules = dir.0.join("node_modules");
    fs::create_dir(&git).unwrap();
    fs::create_dir(&modules).unwrap();
    fs::write(git.join("object"), b"same").unwrap();
    fs::write(modules.join("dependency"), b"same").unwrap();
    fs::write(dir.0.join("db.sqlite-wal"), b"same").unwrap();
    fs::write(dir.0.join("vm.qcow2"), b"same").unwrap();
    fs::write(dir.0.join("document"), b"same").unwrap();
    let roots = vec![
        dir.0.clone(),
        git,
        modules.join("dependency"),
        dir.0.join("vm.qcow2"),
    ];
    let scan = portable::scan(&roots, &[], 1, &NativeBackend, &|| false);
    assert_eq!(scan.files.len(), 1);
    assert_eq!(scan.files[0].path.file_name().unwrap(), "document");
}

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-portable-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove test directory {}: {error}", self.0.display());
        }
    }
}

#[test]
fn scan_and_plan_are_deterministic_and_do_not_double_count_roots() {
    let dir = Sandbox::new();
    fs::create_dir(dir.0.join("excluded")).unwrap();
    fs::write(dir.0.join("excluded/ignored"), b"same").unwrap();
    fs::write(dir.0.join("a"), b"same").unwrap();
    fs::write(dir.0.join("b"), b"same").unwrap();
    fs::write(dir.0.join("c"), b"diff").unwrap();
    let roots = vec![dir.0.clone(), dir.0.join("a")];
    let scan = portable::scan(&roots, &["excluded".into()], 1, &NativeBackend, &|| false);
    assert_eq!(scan.regular_files, 3);
    assert_eq!(scan.files.len(), 3);
    let plan = portable::plan(&scan, &NativeBackend, &|| false);
    assert_eq!(plan.hash_errors, 0);
    assert_eq!(plan.groups, vec![vec![0, 1]]);
    let cancelled = portable::scan(&roots, &[], 1, &NativeBackend, &|| true);
    assert!(cancelled.files.is_empty());
}

#[test]
fn changed_files_are_not_grouped() {
    let dir = Sandbox::new();
    fs::write(dir.0.join("a"), b"same").unwrap();
    fs::write(dir.0.join("b"), b"same").unwrap();
    let scan = portable::scan(
        std::slice::from_ref(&dir.0),
        &[],
        1,
        &NativeBackend,
        &|| false,
    );
    fs::write(dir.0.join("b"), b"changed length").unwrap();
    let plan = portable::plan(&scan, &NativeBackend, &|| false);
    assert!(plan.groups.is_empty());
    assert_eq!(plan.hash_errors, 1);
}

#[cfg(unix)]
#[test]
fn symlinks_are_never_followed() {
    use std::os::unix::fs::symlink;
    let dir = Sandbox::new();
    fs::write(dir.0.join("a"), b"same").unwrap();
    symlink(dir.0.join("a"), dir.0.join("link")).unwrap();
    let scan = portable::scan(
        &[dir.0.clone(), dir.0.join("link")],
        &[],
        1,
        &NativeBackend,
        &|| false,
    );
    assert_eq!(scan.files.len(), 1);
}

#[test]
fn policy_excludes_portable_candidates_before_planning() {
    let dir = Sandbox::new();
    let a = dir.0.join("a");
    let b = dir.0.join("b");
    let policy = dir.0.join("policy.toml");
    // Native APFS scanning excludes uncompressed files that occupy one block.
    let contents = vec![b'a'; 32 * 1024];
    fs::write(&a, &contents).unwrap();
    fs::write(&b, &contents).unwrap();
    fs::write(
        &policy,
        "schema_version = 1\n[[rules]]\nid = 'deny-all'\npriority = 1\naction = 'deny'\nreason = 'test'\nwhen = { default = true }\n",
    )
    .unwrap();
    let config = OptimizeConfig {
        paths: vec![a, b],
        min_size: 1,
        policy_path: Some(policy),
        ..Default::default()
    };
    let report = Optimizer::new()
        .simulate(&config, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.plan.duplicate_files, 0);
    assert_eq!(report.actions.cloned_files, 0);
    assert!(report.skipped.iter().any(|skip| skip.reason_code
        == veliqo::domain::report::ReasonCode::PolicyExcluded
        && skip.count == 2));
}
