use std::fs;
use std::process::Command;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn tempdir(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-sdk-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

#[test]
fn sdk_dry_run_reports_without_mutating() {
    let dir = tempdir("dry-run");
    let a = dir.join("a.bin");
    let b = dir.join("b.bin");
    let data = vec![42u8; 128 * 1024];
    fs::write(&a, &data).unwrap();
    fs::write(&b, &data).unwrap();
    let before_a = fs::read(&a).unwrap();
    let before_b = fs::read(&b).unwrap();

    let cfg = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        min_size: 1,
        min_saving_percent: 0.0,
        use_cache: false,
        ..Default::default()
    };

    let report = Optimizer::new()
        .optimize(&cfg, &CancellationToken::new())
        .unwrap();
    assert!(report.dry_run);
    assert!(report.scan.logical_bytes > 0);
    assert!(report.duration.scan_ns > 0);
    assert_eq!(report.duration.scan_ms, report.duration.scan_ns / 1_000_000);
    let expected =
        report.scan.logical_bytes as f64 / (report.duration.scan_ns as f64 / 1_000_000_000.0);
    assert_eq!(
        report.efficiency.scanned_logical_bytes_per_second,
        Some(expected)
    );
    assert!(report.efficiency.optimization_bytes_per_second.is_none());
    assert_eq!(fs::read(&a).unwrap(), before_a);
    assert_eq!(fs::read(&b).unwrap(), before_b);
    // JSON schema is stable and parseable by basic checks.
    let json = report.to_json();
    assert!(json.contains("\"schema_version\":1"));
    assert!(json.contains("\"tool\":\"veliqo\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn empty_preview_reports_zero_scan_throughput() {
    let dir = tempdir("empty-scan");
    let config = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        use_cache: false,
        ..Default::default()
    };
    let report = Optimizer::new()
        .optimize(&config, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.scan.logical_bytes, 0);
    assert!(report.duration.scan_ns > 0);
    assert_eq!(
        report.efficiency.scanned_logical_bytes_per_second,
        Some(0.0)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sdk_simulate_is_explicit_no_mutation() {
    let dir = tempdir("simulate");
    let p = dir.join("f.bin");
    fs::write(&p, vec![7u8; 64 * 1024]).unwrap();
    let before = fs::read(&p).unwrap();

    let cfg = OptimizeConfig {
        paths: vec![dir.clone()],
        min_size: 1,
        use_cache: false,
        ..Default::default()
    };
    let report = Optimizer::new()
        .simulate(&cfg, &CancellationToken::new())
        .unwrap();
    assert!(report.dry_run);
    assert_eq!(fs::read(&p).unwrap(), before);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_binary_still_runs_json_dry_run() {
    let dir = tempdir("cli");
    fs::write(dir.join("a.txt"), "hello").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_veliqo"))
        .args(["--dry-run", "--json", "--no-cache", "--min-size", "1"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"schema_version\":1"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn performance_profile_disables_compression_planning() {
    let dir = tempdir("profile");
    let file = dir.join("data.txt");
    fs::write(&file, vec![b'a'; 128 * 1024]).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_veliqo"))
        .args([
            "--dry-run",
            "--json",
            "--no-cache",
            "--no-dedupe",
            "--profile",
            "maximum-performance",
        ])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"groups_and_singles\":0"));
    assert_eq!(fs::read(&file).unwrap(), vec![b'a'; 128 * 1024]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn history_reads_the_platform_journal() {
    let dir = tempdir("history-cli");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    #[cfg(target_os = "macos")]
    let journal = home.join("Library/Caches/veliqo/runs.jsonl");
    #[cfg(target_os = "linux")]
    let journal = home.join(".cache/veliqo/runs.jsonl");
    #[cfg(target_os = "windows")]
    let journal = home.join("AppData/Local/veliqo/cache/runs.jsonl");
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    fs::write(
        &journal,
        concat!(
            "{\"schema_version\":1,\"timestamp_unix_ms\":1000,\"interrupted\":false,\"freed_estimated_bytes\":0,\"phase\":\"started\"}\n",
            "{\"schema_version\":1,\"timestamp_unix_ms\":2000,\"interrupted\":false,\"freed_estimated_bytes\":1024,\"phase\":\"finished\"}\n"
        ),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_veliqo"));
    command.arg("--history");
    command.env_remove("VELIQO_CACHE_DIR");
    #[cfg(target_os = "macos")]
    command.env("HOME", &home);
    #[cfg(target_os = "linux")]
    {
        command.env("HOME", &home);
        command.env("XDG_CACHE_HOME", home.join(".cache"));
    }
    #[cfg(target_os = "windows")]
    command.env("LOCALAPPDATA", home.join("AppData/Local"));
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("1970-01-01 00:00:01 UTC"), "{stdout}");
    assert!(stdout.contains("(1000 ms)"), "{stdout}");
    assert!(stdout.contains("1 KiB"), "{stdout}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_profile_protects_recently_modified_files() {
    let dir = tempdir("adaptive");
    let file = dir.join("data.txt");
    let data = vec![b'a'; 128 * 1024];
    fs::write(&file, &data).unwrap();
    let config = OptimizeConfig {
        paths: vec![dir.clone()],
        dry_run: true,
        use_cache: false,
        ..Default::default()
    }
    .with_profile(veliqo::Profile::Adaptive);
    let report = Optimizer::new()
        .optimize(&config, &CancellationToken::new())
        .unwrap();
    assert!(
        report.skipped.iter().any(|skip| {
            skip.reason_code == veliqo::ReasonCode::WorkloadActive && skip.count == 1
        }),
        "expected the recent file to be protected, got {report:?}"
    );
    assert_eq!(fs::read(&file).unwrap(), data);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_data_is_readable_after_removing_the_cli() {
    use std::os::macos::fs::MetadataExt;

    let dir = tempdir("removed-cli");
    let data_dir = dir.join("data");
    let home = dir.join("home");
    fs::create_dir(&data_dir).unwrap();
    fs::create_dir(&home).unwrap();
    if veliqo::system::validate_apfs_path(&data_dir).is_err() {
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    let document = data_dir.join("document.txt");
    let reference = dir.join("reference.txt");
    let contents = b"A searchable native document with no Veliqo dependency.\n".repeat(16_384);
    fs::write(&document, &contents).unwrap();
    fs::write(&reference, &contents).unwrap();
    let cli = dir.join("veliqo-copy");
    fs::copy(env!("CARGO_BIN_EXE_veliqo"), &cli).unwrap();
    let output = Command::new(&cli)
        .args([
            "--no-dedupe",
            "--no-cache",
            "--algorithm",
            "lzfse",
            "--min-size",
            "1",
            "--cooldown-seconds",
            "0",
            "--json",
        ])
        .arg(&data_dir)
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let compressed =
        MetadataExt::st_flags(&fs::metadata(&document).unwrap()) & libc::UF_COMPRESSED != 0;
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let compressed_files = report["actions"]["compressed_files"].as_u64().unwrap();
    assert_eq!(compressed_files, if compressed { 1 } else { 0 }, "{report}");
    if !compressed {
        assert!(
            report["skipped"].as_array().is_some_and(|skipped| {
                skipped
                    .iter()
                    .any(|entry| entry["reason_code"] == "access_budget" && entry["count"] == 1)
            }),
            "expected the runtime cost policy to explain the skip: {report}"
        );
    }
    fs::remove_file(cli).unwrap();
    assert!(
        Command::new("/usr/bin/cmp")
            .arg(&document)
            .arg(&reference)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("/usr/bin/grep")
            .args(["-F", "-q", "searchable native document"])
            .arg(&document)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(fs::read(document).unwrap(), contents);
    fs::remove_dir_all(dir).unwrap();
}
