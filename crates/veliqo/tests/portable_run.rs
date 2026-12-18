use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    p.push(format!("veliqo-{name}-{}-{n}", std::process::id()));
    fs::create_dir(&p).unwrap();
    p
}

#[test]
fn dry_run_reports_duplicates_without_mutating() {
    let dir = temp_dir("dryrun");
    let a = dir.join("a.bin");
    let b = dir.join("b.bin");
    let payload = vec![42u8; 32 * 1024];
    fs::write(&a, &payload).unwrap();
    fs::write(&b, &payload).unwrap();

    let cfg = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        dedupe: true,
        compress: false,
        min_size: 1,
        ..Default::default()
    };
    let report = Optimizer::new()
        .optimize(&cfg, &CancellationToken::new())
        .unwrap();
    assert!(report.report().dry_run);
    assert_eq!(report.report().plan.duplicate_files, 2);
    // Files must remain unchanged.
    assert_eq!(fs::read(&a).unwrap(), payload);
    assert_eq!(fs::read(&b).unwrap(), payload);

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancellation_is_reported() {
    let dir = temp_dir("cancel");
    fs::write(dir.join("a.bin"), vec![1u8; 1024]).unwrap();
    let cfg = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        min_size: 1,
        ..Default::default()
    };
    let token = CancellationToken::new();
    token.cancel();
    let err = Optimizer::new().optimize(&cfg, &token).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn missing_root_is_an_error_in_both_modes() {
    let dir = temp_dir("missing");
    let missing = dir.join("does-not-exist");
    for dry_run in [true, false] {
        let cfg = OptimizeConfig {
            paths: vec![missing.clone()],
            dry_run,
            ..Default::default()
        };
        let err = Optimizer::new()
            .optimize(&cfg, &CancellationToken::new())
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(err.to_string().contains("does-not-exist"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsupported_compression_is_reported_not_claimed() {
    let dir = temp_dir("compress");
    use veliqo::domain::filesystem::{FilesystemBackend, Support};
    use veliqo::system::NativeBackend;
    if NativeBackend.capabilities(&dir).unwrap().compression != Support::Unsupported {
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    fs::write(dir.join("a.bin"), vec![1u8; 1024]).unwrap();
    let cfg = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        dedupe: false,
        compress: true,
        min_size: 1,
        ..Default::default()
    };
    let report = Optimizer::new()
        .optimize(&cfg, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.report().actions.compressed_files, 0);
    let msgs: Vec<String> = report
        .report()
        .skipped
        .iter()
        .map(|s| s.message.clone())
        .collect();
    assert!(
        report
            .report()
            .skipped
            .iter()
            .any(|s| s.message.contains("transparent compression unavailable")),
        "skips: {msgs:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}
