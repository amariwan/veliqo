//! Real-filesystem integration tests.
//!
//! These run against the volume backing the system temporary directory. They
//! never touch user data: every file is created in a unique temporary directory
//! and removed afterwards. Mutation assertions are capability-gated, while
//! content preservation is asserted unconditionally.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use veliqo::domain::filesystem::FilesystemBackend;
use veliqo::domain::progress::ProgressEvent;
use veliqo::system::NativeBackend;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

// Mutating optimizer runs share the process-wide journal lock.
static OPTIMIZER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serialize_optimizer_tests() -> std::sync::MutexGuard<'static, ()> {
    OPTIMIZER_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn test_root() -> PathBuf {
    // Point this at a Btrfs/XFS/ReFS/ZFS volume to exercise those backends.
    std::env::var_os("VELIQO_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = test_root().join(format!(
        "veliqo-integration-{name}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

fn payload(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect()
}

fn config(dir: &Path, dry_run: bool) -> OptimizeConfig {
    OptimizeConfig {
        paths: vec![dir.to_path_buf()],
        dry_run,
        dedupe: true,
        compress: false,
        min_size: 1,
        ..Default::default()
    }
}

fn write_duplicates(dir: &Path) -> (Vec<PathBuf>, Vec<u8>) {
    let data = payload(0xc0ffee, 256 * 1024);
    let paths = (0..3)
        .map(|i| {
            let path = dir.join(format!("dup-{i}.bin"));
            fs::write(&path, &data).unwrap();
            path
        })
        .collect();
    (paths, data)
}

#[test]
fn real_filesystem_optimize_preserves_content() {
    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("optimize");
    let (paths, data) = write_duplicates(&dir);
    fs::write(dir.join("unique.bin"), payload(7, 4096)).unwrap();

    let report = Optimizer::new()
        .optimize(&config(&dir, false), &CancellationToken::new())
        .unwrap();

    for path in &paths {
        assert_eq!(fs::read(path).unwrap(), data, "content changed: {path:?}");
    }
    let caps = NativeBackend.capabilities(&dir).unwrap();
    let supported = !matches!(
        caps.deduplication,
        veliqo::domain::filesystem::Support::Unsupported
    );
    if supported {
        // A backend may still decline per call, but it must not report sharing
        // without the filesystem accepting it.
        assert!(report.actions.cloned_bytes <= 3 * data.len() as u64);
    } else {
        assert_eq!(report.actions.cloned_files, 0);
    }
    if caps.filesystem == "btrfs" && supported {
        // Kernel compare-and-share of identical files must succeed on Btrfs.
        assert!(
            report.actions.cloned_files > 0,
            "btrfs shared nothing: {report:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn native_deduplication_compares_contents_before_sharing() {
    use veliqo::domain::filesystem::{Deduplication, Support};

    let dir = temp_dir("native-compare");
    let backend = NativeBackend;
    let caps = backend.capabilities(&dir).unwrap();
    let required = std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_some();
    if caps.deduplication != Support::Conditional {
        assert!(!required, "deduplication required on {}", caps.filesystem);
        fs::remove_dir_all(dir).unwrap();
        return;
    }

    let source = dir.join("source");
    let equal = dir.join("equal");
    let different = dir.join("different");
    let data = payload(0xc0ffee, 256 * 1024);
    let other = payload(7, data.len());
    fs::write(&source, &data).unwrap();
    fs::write(&equal, &data).unwrap();
    fs::write(&different, &other).unwrap();

    let stamp = |path: &Path| backend.stamp(&fs::metadata(path).unwrap());
    let source_stamp = stamp(&source);
    let equal_result = backend
        .deduplicate((&source, &source_stamp), (&equal, &stamp(&equal)))
        .unwrap();
    let different_result = backend
        .deduplicate((&source, &stamp(&source)), (&different, &stamp(&different)))
        .unwrap();
    if required {
        assert_eq!(
            equal_result,
            Deduplication::Shared {
                bytes: data.len() as u64
            },
            "{} failed to share identical files",
            caps.filesystem
        );
        assert_eq!(different_result, Deduplication::Different);
    } else {
        assert!(matches!(
            equal_result,
            Deduplication::Shared { .. } | Deduplication::Unsupported
        ));
        assert!(matches!(
            different_result,
            Deduplication::Different | Deduplication::Unsupported
        ));
    }
    assert_eq!(fs::read(&source).unwrap(), data);
    assert_eq!(fs::read(&equal).unwrap(), data);
    assert_eq!(fs::read(&different).unwrap(), other);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn native_ranges_compare_bytes_before_sharing() {
    use std::io::{Seek, SeekFrom, Write};
    use veliqo::domain::filesystem::{DedupeRange, Deduplication};

    let dir = temp_dir("range-compare");
    let source = dir.join("source");
    let target = dir.join("target");
    let required = std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_some();
    fs::write(&source, payload(0xc0ffee, 1024 * 1024)).unwrap();
    let Some(alignment) = NativeBackend.dedupe_range_alignment(&source).unwrap() else {
        assert!(!required, "native range sharing required");
        fs::remove_dir_all(dir).unwrap();
        return;
    };
    let length = usize::try_from(alignment).unwrap();
    let original = payload(0xc0ffee, length * 3);
    let mut changed = original.clone();
    changed[length..length * 2].copy_from_slice(&payload(7, length));
    fs::write(&source, &original).unwrap();
    fs::write(&target, &changed).unwrap();
    let stamp = |path: &Path| NativeBackend.stamp(&fs::metadata(path).unwrap());
    let different = DedupeRange {
        source_offset: alignment,
        target_offset: alignment,
        length: alignment,
    };
    let result = NativeBackend.deduplicate_ranges(
        (&source, &stamp(&source)),
        (&target, &stamp(&target)),
        &[different],
        &|| false,
    );
    if required || matches!(result, Ok(Deduplication::Different)) {
        assert_eq!(result.unwrap(), Deduplication::Different);
        let result = NativeBackend
            .deduplicate_ranges(
                (&source, &stamp(&source)),
                (&target, &stamp(&target)),
                &[DedupeRange {
                    source_offset: 0,
                    target_offset: 0,
                    length: alignment,
                }],
                &|| false,
            )
            .unwrap();
        assert_eq!(result, Deduplication::Shared { bytes: alignment });
    }
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&target).unwrap(), changed);
    // A normal random write must remain private to the destination.
    let mut file = fs::OpenOptions::new().write(true).open(&target).unwrap();
    let offset = alignment / 2;
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(b"private write").unwrap();
    file.sync_all().unwrap();
    let offset = usize::try_from(offset).unwrap();
    changed[offset..offset + 13].copy_from_slice(b"private write");
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&target).unwrap(), changed);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn partial_deduplication_preserves_distinct_files() {
    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("partial");
    let source = dir.join("a-source");
    let target = dir.join("b-target");
    let data = payload(0xc0ffee, 8 * 1024 * 1024);
    let mut changed = data.clone();
    changed[..4096].copy_from_slice(&payload(7, 4096));
    changed.extend_from_slice(&payload(13, 4096));
    fs::write(&source, &data).unwrap();
    fs::write(&target, &changed).unwrap();
    // Recent fixtures are classified as hot and intentionally fail the
    // foreground cost budget. Exercise the background candidate path here.
    let modified = SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
    for path in [&source, &target] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }
    // FIEMAP cannot describe delayed allocation. These are test-owned files.
    fs::File::open(&source).unwrap().sync_all().unwrap();
    fs::File::open(&target).unwrap().sync_all().unwrap();
    let supported = NativeBackend
        .dedupe_range_alignment(&source)
        .unwrap()
        .is_some();
    let required = std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_some();
    assert!(!required || supported, "native range sharing required");

    let mut options = config(&dir, true);
    options.partial_dedupe = true;
    let dry = Optimizer::new()
        .optimize(&options, &CancellationToken::new())
        .unwrap();
    if supported {
        assert!(dry.actions.range_planned_bytes > 0, "{dry:?}");
        assert_eq!(dry.actions.range_shared_bytes, 0);
    }
    assert_eq!(fs::read(&source).unwrap(), data);
    assert_eq!(fs::read(&target).unwrap(), changed);

    options.dry_run = false;
    let actual = Optimizer::new()
        .optimize(&options, &CancellationToken::new())
        .unwrap();
    if required {
        assert!(actual.actions.range_shared_bytes > 0, "{actual:?}");
        assert_eq!(actual.actions.range_shared_files, 1);
    }
    assert_eq!(fs::read(&source).unwrap(), data);
    assert_eq!(fs::read(&target).unwrap(), changed);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn whole_group_source_can_supply_partial_targets() {
    use veliqo::core::{partial, portable};

    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("whole-and-partial");
    let data = payload(0x12345, 4 * 1024 * 1024);
    let mut second = data.clone();
    second[1024 * 1024..1024 * 1024 + 4096].copy_from_slice(&payload(7, 4096));
    let mut fourth = data.clone();
    fourth[512 * 1024..512 * 1024 + 4096].copy_from_slice(&payload(13, 4096));
    let paths = ["a.bin", "b.bin", "c.bin", "d.bin"].map(|name| dir.join(name));
    let modified = SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
    for (path, contents) in paths.iter().zip([&data, &second, &data, &fourth]) {
        fs::write(path, contents).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
    }
    let supported = NativeBackend
        .dedupe_range_alignment(&paths[0])
        .unwrap()
        .is_some();
    if std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_some() {
        assert!(supported, "native range sharing required");
    }
    if supported {
        let scan = portable::scan(std::slice::from_ref(&dir), &[], 1, &NativeBackend, &|| {
            false
        });
        let whole = portable::plan(&scan, &NativeBackend, &|| false);
        assert_eq!(whole.groups, vec![vec![0, 2]]);
        let plan = partial::plan_with_options(
            &scan,
            &whole,
            &NativeBackend,
            &partial::Options::default(),
            &|| false,
        );
        assert!(
            plan.targets
                .iter()
                .all(|target| target.target != 0 && target.target != 2)
        );
        assert!(
            plan.targets
                .iter()
                .any(|target| target.source == 0 && target.target == 3),
            "{plan:?}"
        );
        // The SDK may defer background planning under host resource pressure.
        // Exercise the same native engines with the deterministic plan above.
        let whole_result = veliqo::engine::portable::execute_checked_with_progress(
            &scan,
            &whole,
            &NativeBackend,
            false,
            &|| false,
            &mut veliqo::domain::progress::NoProgress,
        )
        .unwrap();
        assert!(whole_result.shared_bytes > 0, "{whole_result:?}");
        let result = veliqo::engine::partial::execute(
            &scan,
            &whole,
            &plan,
            &NativeBackend,
            false,
            &|| false,
            &mut veliqo::engine::portable::NoObserver,
        )
        .unwrap();
        assert!(result.shared_bytes > 0, "{result:?}");
        assert_eq!(result.planned_bytes, plan.planned_bytes);
    }
    for (path, contents) in paths.iter().zip([&data, &second, &data, &fourth]) {
        assert_eq!(&fs::read(path).unwrap(), contents);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn partial_plans_multiple_sources_deterministically() {
    use veliqo::core::{partial, portable};
    use veliqo::persistence::index::{ChunkIndex, IndexConfig};

    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("multi-source");
    let a = payload(0x12345, 2 * 1024 * 1024);
    let b = payload(0x789ab, 2 * 1024 * 1024);
    let mut combined = a[..512 * 1024].to_vec();
    combined.extend_from_slice(&b[..512 * 1024]);
    let paths = [dir.join("a.bin"), dir.join("b.bin"), dir.join("c.bin")];
    for (path, data) in paths.iter().zip([&a, &b, &combined]) {
        fs::write(path, data).unwrap();
        fs::File::open(path).unwrap().sync_all().unwrap();
    }
    let supported = NativeBackend
        .dedupe_range_alignment(&paths[0])
        .unwrap()
        .is_some();
    if std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_some() {
        assert!(supported, "native range sharing required");
    }
    if supported {
        let scan = portable::scan(std::slice::from_ref(&dir), &[], 1, &NativeBackend, &|| {
            false
        });
        let whole = portable::Plan::default();
        let cache_dir = temp_dir("multi-source-cache");
        let cache = ChunkIndex::open(
            &IndexConfig::new(cache_dir.join("index.sqlite")),
            veliqo::core::chunking::Params::default().fingerprint(),
        )
        .unwrap();
        let plan = |workers| {
            partial::plan_with_options(
                &scan,
                &whole,
                &NativeBackend,
                &partial::Options {
                    cache: Some(&cache),
                    workers,
                    // Exercise streaming fallback for the larger source files.
                    limits: partial::Limits {
                        max_file_chunks: 128,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                &|| false,
            )
        };
        let first = plan(1);
        let parallel = plan(4);
        let ranges = |plan: &partial::PartialPlan| {
            plan.targets
                .iter()
                .map(|t| (t.source, t.target, t.ranges.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(ranges(&first), ranges(&parallel));
        assert!(first.capped);
        assert!(parallel.cache_hits >= 2, "{parallel:?}");
        assert!(
            first.targets.iter().any(|t| t.source == 0 && t.target == 2),
            "{first:?}"
        );
        assert!(
            first.targets.iter().any(|t| t.source == 1 && t.target == 2),
            "{first:?}"
        );
        drop(cache);
        fs::remove_dir_all(cache_dir).unwrap();
    }
    for (path, expected) in paths.iter().zip([a, b, combined]) {
        assert_eq!(fs::read(path).unwrap(), expected);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn real_filesystem_dry_run_never_mutates() {
    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("dry");
    let (paths, data) = write_duplicates(&dir);
    let before: Vec<_> = paths
        .iter()
        .map(|p| fs::metadata(p).unwrap().modified().unwrap())
        .collect();

    let report = Optimizer::new()
        .optimize(&config(&dir, true), &CancellationToken::new())
        .unwrap();
    assert!(report.dry_run);
    for (path, mtime) in paths.iter().zip(before) {
        assert_eq!(fs::read(path).unwrap(), data);
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), mtime);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn progress_events_are_ordered_and_finish() {
    let _serial = serialize_optimizer_tests();
    let dir = temp_dir("progress");
    write_duplicates(&dir);
    let mut events = Vec::new();
    {
        let mut sink = |event| events.push(event);
        Optimizer::new()
            .optimize_with_progress(&config(&dir, true), &CancellationToken::new(), &mut sink)
            .unwrap();
    }
    assert_eq!(events.last(), Some(&ProgressEvent::Finished), "{events:?}");
    assert!(matches!(
        events.first(),
        Some(ProgressEvent::ScanCompleted { .. })
    ));
    assert!(matches!(
        events.get(1),
        Some(ProgressEvent::PlanCompleted { .. })
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_compressed_files_allow_native_edits_and_atomic_saves() {
    let _serial = serialize_optimizer_tests();
    use std::io::Write;
    use std::os::macos::fs::MetadataExt;
    use veliqo::domain::filesystem::Support;

    // Isolate the journal without changing the environment of parallel tests.
    if std::env::var_os("VELIQO_NATIVE_EDIT_TEST_CHILD").is_none() {
        let home = temp_dir("native-edit-home");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "apfs_compressed_files_allow_native_edits_and_atomic_saves",
            ])
            .env("VELIQO_NATIVE_EDIT_TEST_CHILD", "1")
            .env("HOME", &home)
            .status();
        fs::remove_dir_all(home).unwrap();
        assert!(status.unwrap().success());
        return;
    }
    let dir = temp_dir("native-edit");
    if NativeBackend.capabilities(&dir).unwrap().compression != Support::Native {
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    let edited = dir.join("edited.txt");
    let saved = dir.join("saved.txt");
    let data = b"A native document that can be edited without Veliqo.\n".repeat(16_384);
    fs::write(&edited, &data).unwrap();
    // Use distinct files so this test exercises two independent compressions.
    let mut saved_data = data.clone();
    saved_data.extend_from_slice(b"A separate document.\n");
    fs::write(&saved, &saved_data).unwrap();
    let mut config = OptimizeConfig {
        paths: vec![dir.clone()],
        dedupe: false,
        compress: true,
        // Codec selection uses sampled timings. Pin the codec so this test
        // exercises native editing even while other verification jobs run.
        algorithm: veliqo::Algorithm::Lzfse,
        min_size: 1,
        use_cache: false,
        // This fixture exercises native editing when the optimizer's
        // cost-benefit policy accepts the compression.
        max_read_overhead_percent: Some(1_000_000_000.0),
        ..Default::default()
    };
    // This fixture checks native editing, independent of host power state.
    config.efficiency.defer_on_low_power_or_thermal = false;
    let report = Optimizer::new()
        .optimize(&config, &CancellationToken::new())
        .unwrap();
    let budget_skips: u64 = report
        .skipped
        .iter()
        .filter(|skip| skip.reason_code == veliqo::ReasonCode::AccessBudget)
        .map(|skip| skip.count)
        .sum();
    let unexpected_skips: Vec<_> = report
        .skipped
        .iter()
        .filter(|skip| skip.reason_code != veliqo::ReasonCode::AccessBudget)
        .collect();
    assert!(
        unexpected_skips.is_empty(),
        "unexpected skip reasons before budget fallback: {unexpected_skips:?}"
    );
    assert_eq!(
        report.actions.compressed_files + budget_skips,
        2,
        "unexpected compression outcome: {:?}",
        report.skipped
    );
    if report.actions.compressed_files != 2 {
        // Native edit semantics are covered deterministically in the APFS
        // unit test, where policy rates are controlled. Keep this integration
        // test tolerant of an intentional runtime cost-policy rejection.
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    for path in [&edited, &saved] {
        assert_ne!(
            MetadataExt::st_flags(&fs::metadata(path).unwrap()) & libc::UF_COMPRESSED,
            0
        );
    }

    // Native tools read the compressed file through ordinary filesystem APIs.
    // Git's configuration and templates are isolated from the user's setup.
    let git = || {
        let mut command = std::process::Command::new("git");
        command
            .arg("-C")
            .arg(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        command
    };
    let git_available = git()
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if git_available {
        assert!(
            git()
                .args(["init", "--quiet", "--template="])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git()
                .args(["add", "--", "edited.txt"])
                .status()
                .unwrap()
                .success()
        );
        let staged = git().args(["show", ":edited.txt"]).output().unwrap();
        assert!(staged.status.success());
        assert_eq!(staged.stdout, data);
    } else {
        eprintln!("Git unavailable; skipping Git compatibility check");
    }
    let rg = || std::process::Command::new("rg");
    if rg()
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        assert!(
            rg().args([
                "--no-config",
                "--fixed-strings",
                "--quiet",
                "A native document"
            ])
            .arg(&edited)
            .status()
            .unwrap()
            .success()
        );
    } else {
        eprintln!("ripgrep unavailable; skipping ripgrep compatibility check");
    }

    let mut writer = fs::OpenOptions::new().append(true).open(&edited).unwrap();
    writer.write_all(b"native edit\n").unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    let mut expected = data.clone();
    expected.extend_from_slice(b"native edit\n");
    assert_eq!(fs::read(&edited).unwrap(), expected);
    if git_available {
        let diff = git()
            .args(["diff", "--name-only", "--", "edited.txt"])
            .output()
            .unwrap();
        assert!(diff.status.success());
        assert_eq!(diff.stdout, b"edited.txt\n");
    }

    let temporary = dir.join("editor-save.tmp");
    let replacement = b"an editor saved a new document\n";
    let mut writer = fs::File::create(&temporary).unwrap();
    writer.write_all(replacement).unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    fs::rename(&temporary, &saved).unwrap();
    assert_eq!(fs::read(&saved).unwrap(), replacement);
    assert_eq!(fs::read(&edited).unwrap(), expected);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_deoptimization_materializes_compressed_files() {
    let _serial = serialize_optimizer_tests();
    use std::os::macos::fs::MetadataExt;
    use veliqo::domain::filesystem::Support;

    let dir = temp_dir("deopt");
    if NativeBackend.capabilities(&dir).unwrap().compression != Support::Native {
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    let path = dir.join("document.txt");
    let line = b"veliqo deoptimization fixture: the quick brown fox jumps over the lazy dog.\n";
    let mut data = Vec::new();
    while data.len() < 512 * 1024 {
        data.extend_from_slice(line);
    }
    fs::write(&path, &data).unwrap();
    let compressed = OptimizeConfig {
        paths: vec![dir.clone()],
        dedupe: false,
        compress: true,
        min_size: 1,
        min_saving_percent: 0.0,
        use_cache: false,
        ..Default::default()
    };
    let report = Optimizer::new()
        .optimize(&compressed, &CancellationToken::new())
        .unwrap();
    if report.actions.compressed_files == 0 {
        // A filesystem or size heuristic declined; nothing to reverse.
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    assert_ne!(
        MetadataExt::st_flags(&fs::metadata(&path).unwrap()) & libc::UF_COMPRESSED,
        0
    );
    assert_eq!(fs::read(&path).unwrap(), data);

    let materialized = OptimizeConfig {
        deoptimize: true,
        ..compressed
    };
    let report = Optimizer::new()
        .optimize(&materialized, &CancellationToken::new())
        .unwrap();
    assert!(
        report.actions.deoptimized_files >= 1,
        "{:?}",
        report.skipped
    );
    assert_eq!(
        MetadataExt::st_flags(&fs::metadata(&path).unwrap()) & libc::UF_COMPRESSED,
        0
    );
    assert_eq!(fs::read(&path).unwrap(), data);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn real_filesystem_preserves_permissions() {
    let _serial = serialize_optimizer_tests();
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("perm");
    let (paths, _) = write_duplicates(&dir);
    let mode = 0o640;
    for path in &paths {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    let _ = Optimizer::new()
        .optimize(&config(&dir, false), &CancellationToken::new())
        .unwrap();
    for path in &paths {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            mode,
            "permissions changed: {path:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
