use super::{Condition, Evidence, PolicySnapshot, Rule, WorkloadClass, protection};
use std::path::Path;

#[test]
fn workload_rules_match_only_their_class() {
    let policy = PolicySnapshot {
        rules: vec![Rule {
            id: "cold".into(),
            priority: 1,
            action: "deny".into(),
            reason: "cold data goes to the archive".into(),
            when: Condition {
                workload: Some("cold".into()),
                ..Condition::default()
            },
        }],
        ..PolicySnapshot::default()
    };
    let evidence = |workload| Evidence {
        path: Path::new("/work/file"),
        size_bytes: 1,
        is_regular_file: true,
        workload,
    };
    let cold = policy.evaluate(&evidence(WorkloadClass::Cold));
    assert!(!cold.decision.allowed);
    assert_eq!(cold.decision.notes, vec!["cold data goes to the archive"]);
    for class in [
        WorkloadClass::Hot,
        WorkloadClass::Warm,
        WorkloadClass::Unknown,
    ] {
        assert!(policy.evaluate(&evidence(class)).decision.allowed);
    }
    // An unknown class name is not a rule that can never match.
    assert!(
        !Condition {
            workload: Some("frozen".into()),
            ..Condition::default()
        }
        .valid()
    );
}

#[test]
fn protects_workloads_and_explicit_paths() {
    for path in [
        "/work/.git/objects/file",
        "/work/.git",
        "/work/.hg/store/file",
        "/work/node_modules/pkg/file",
        "/work/TARGET/debug/file",
        "/work/Library/CloudStorage/OneDrive - Work/file",
        "/work/vm.qcow2",
        "/work/data.SQLITE3-wal",
        "/work/data.db3-shm",
        "/work/guest.vmwarevm/disk",
        "/work/venv/file",
        "/work/.veliqo-tmp.123.0",
        "/work/file.veliqo-changed.1",
        "/work/Library/Caches/veliqo/runs.jsonl",
    ] {
        assert!(protection::file(Path::new(path)), "{path}");
        assert!(
            !PolicySnapshot::empty()
                .evaluate(&Evidence {
                    path: Path::new(path),
                    size_bytes: 100,
                    is_regular_file: true,
                    workload: WorkloadClass::Unknown,
                })
                .decision
                .allowed
        );
    }
    for path in [
        "/work/src/main.rs",
        "/work/target",
        "/work/doc.pdf",
        "/usr2/data",
    ] {
        assert!(!protection::file(Path::new(path)), "{path}");
    }
}

#[test]
fn protects_native_system_roots() {
    #[cfg(unix)]
    let paths = ["/usr/local/file", "/System/Library/file"];
    #[cfg(windows)]
    let paths = [
        r"C:\Windows\System32\file",
        r"C:\Program Files\app\file",
        r"C:\ProgramData\app\file",
    ];
    for path in paths {
        assert!(Path::new(path).is_absolute(), "{path}");
        assert!(protection::file(Path::new(path)), "{path}");
        assert!(
            !PolicySnapshot::empty()
                .evaluate(&Evidence {
                    path: Path::new(path),
                    size_bytes: 100,
                    is_regular_file: true,
                    workload: WorkloadClass::Unknown,
                })
                .decision
                .allowed
        );
    }
}
