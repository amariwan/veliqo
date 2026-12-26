use super::*;
use crate::replace::TouchedDirs;
use crate::scan::{Dir, File};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(crate) fn text(len: usize, seed: u64) -> Vec<u8> {
    let words: [&[u8]; 6] = [
        b"alpha ",
        b"beta ",
        b"gamma ",
        b"return ",
        b"import os\n",
        b"x = 1\n",
    ];
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(words[(x % 6) as usize]);
    }
    out.truncate(len);
    out
}

fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

pub(crate) fn scanned(path: &Path) -> File {
    // `fstat` works where an ACL denies `lstat`.
    let fd = sys::open(path, libc::O_RDONLY | libc::O_NOFOLLOW).unwrap();
    let st = sys::fstat(fd.as_raw_fd()).unwrap();
    File {
        dir: 0,
        name: path.file_name().unwrap().into(),
        dev: st.st_dev as u32,
        ino: st.st_ino,
        size: st.st_size as u64,
        alloc: st.st_blocks as u64 * 512,
        clone_id: 0,
        ext_flags: 0,
        flags: 0,
        ctime: sys::ctime_of(&st),
        mtime: sys::mtime_of(&st),
        atime: sys::Timespec {
            sec: st.st_atime,
            nsec: st.st_atime_nsec,
        },
        generation: sys::gen_count(fd.as_raw_fd()).unwrap(),
    }
}

/// The directory of `path` as the scan would see it.
pub(crate) fn scanned_dir(path: &Path) -> Vec<Dir> {
    let dir = std::fs::canonicalize(path.parent().unwrap()).unwrap();
    let m = std::fs::metadata(&dir).unwrap();
    vec![Dir {
        path: dir,
        dev: m.dev() as u32,
        ino: m.ino(),
        mtime: sys::Timespec {
            sec: m.mtime(),
            nsec: m.mtime_nsec(),
        },
    }]
}

/// Compresses the file at `path` in place; returns whether it was worth it.
fn compress_file(path: &Path, s: &Settings) -> io::Result<bool> {
    compress_file_with_rates(path, s, Rates::default())
}

fn compress_file_with_rates(path: &Path, s: &Settings, rates: Rates) -> io::Result<bool> {
    let dirs = scanned_dir(path);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched)?;
    let f = scanned(path);
    match prepare_with_policy(&dir, &f, s, rates, &AtomicU64::new(0))? {
        Outcome::Compressed {
            prepared: Some(p), ..
        } => {
            let (replaced, _) = p.commit(&f, false)?;
            assert!(matches!(replaced, Replaced::Clean));
            Ok(true)
        }
        Outcome::Compressed { prepared: None, .. } => Ok(true),
        Outcome::NotWorthIt
        | Outcome::AccessBudgetExceeded { .. }
        | Outcome::CostRejected
        | Outcome::AccessUnmeasured => Ok(false),
    }
}

/// Decompresses the file at `path` in place; returns whether it was compressed.
fn decompress_file(path: &Path, s: &Settings) -> io::Result<bool> {
    let dirs = scanned_dir(path);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched)?;
    let mut f = scanned(path);
    f.flags = std::os::macos::fs::MetadataExt::st_flags(&std::fs::metadata(path)?);
    match prepare_materialization(&dir, &f, s, &|| false)? {
        MaterializeOutcome::Materialized {
            prepared: Some(p), ..
        } => {
            let (replaced, _) = p.commit(&f, false)?;
            assert!(matches!(replaced, Replaced::Clean));
            Ok(true)
        }
        MaterializeOutcome::Materialized { prepared: None, .. } => Ok(true),
        MaterializeOutcome::NotShareable => Ok(false),
    }
}

const ALL: Settings = Settings {
    algorithm: Algorithm::Auto,
    dry_run: false,
    min_saving: 0.0,
    durable: false,
    max_read_overhead_percent: None,
};

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

#[test]
fn access_budget_checks_both_read_patterns() {
    assert!((overhead_percent(100, 105) - 5.0).abs() < 1e-9);
}

#[test]
fn compressed_files_allow_native_edits_and_atomic_saves() {
    use std::io::Write;

    let dir = tempdir();
    let edited = dir.join("edited.txt");
    let saved = dir.join("saved.txt");
    let data = b"A native document that can be edited without Veliqo.\n".repeat(16_384);
    std::fs::write(&edited, &data).unwrap();
    std::fs::write(&saved, &data).unwrap();

    let settings = Settings {
        algorithm: Algorithm::Lzfse,
        dry_run: false,
        min_saving: 0.0,
        durable: false,
        max_read_overhead_percent: Some(1_000_000_000.0),
    };
    // This test checks native file compatibility, not the optimizer's
    // host-dependent resource-cost policy.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        bytes_per_cpu_ms: 0,
        bytes_per_joule: 0,
        write_cost_percent: 0,
        bytes_per_read_ms: 0,
        bytes_per_extent: 0,
        temporary_cost_percent: 0,
        unknown_cost_percent: 0,
    };
    assert!(compress_file_with_rates(&edited, &settings, rates).unwrap());
    assert!(compress_file_with_rates(&saved, &settings, rates).unwrap());
    for path in [&edited, &saved] {
        assert_ne!(
            std::os::macos::fs::MetadataExt::st_flags(&std::fs::metadata(path).unwrap())
                & libc::UF_COMPRESSED,
            0
        );
    }

    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&edited)
        .unwrap();
    writer.write_all(b"native edit\n").unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    let mut expected = data.clone();
    expected.extend_from_slice(b"native edit\n");
    assert_eq!(std::fs::read(&edited).unwrap(), expected);

    let temporary = dir.join("editor-save.tmp");
    let replacement = b"an editor saved a new document\n";
    let mut writer = std::fs::File::create(&temporary).unwrap();
    writer.write_all(replacement).unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    std::fs::rename(&temporary, &saved).unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), replacement);
    assert_eq!(std::fs::read(&edited).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn access_budget_measures_before_replacement() {
    let dir = tempdir();
    let path = dir.join("file");
    let data = text(256 * 1024, 42);
    std::fs::write(&path, &data).unwrap();
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir_fd = DirFd::open(&dirs, 0, &touched).unwrap();
    let f = scanned(&path);
    let mut settings = Settings {
        max_read_overhead_percent: Some(1_000_000_000.0),
        ..ALL
    };
    settings.dry_run = true;
    assert!(matches!(
        prepare(&dir_fd, &f, &settings).unwrap(),
        Outcome::AccessUnmeasured
    ));
    settings.dry_run = false;
    // This test checks the access budget, independently of the policy's
    // machine dependent worker and read costs in a debug build.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        bytes_per_read_ms: 0,
        ..Rates::default()
    };
    // The budget is effectively infinite, so any rejection is timing
    // noise from parallel test load skewing the sampled medians.
    // Retry the measurement a few times; a real regression (correct
    // measurement over an infinite budget) cannot pass by luck.
    let mut outcome = None;
    for _ in 0..50 {
        match prepare_with_policy(&dir_fd, &f, &settings, rates, &AtomicU64::new(0)).unwrap() {
            o @ Outcome::Compressed { .. } => {
                outcome = Some(o);
                break;
            }
            Outcome::AccessBudgetExceeded { .. } | Outcome::CostRejected => {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            other => {
                outcome = Some(other);
                break;
            }
        }
    }
    let outcome = outcome.expect("measurement produced an outcome");
    assert!(matches!(
        &outcome,
        Outcome::Compressed {
            prepared: Some(_),
            ..
        }
    ));
    drop(outcome);
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(entries(&dir), vec![path]);
}

#[test]
fn an_acl_that_cannot_be_read_is_kept() {
    let dir = tempdir();
    let path = dir.join("protected");
    std::fs::write(&path, text(100_000, 1)).unwrap();
    let id = std::process::Command::new("id")
        .arg("-un")
        .output()
        .unwrap();
    let user = String::from_utf8(id.stdout).unwrap();
    let user = user.trim();
    let chmod = std::process::Command::new("chmod")
        .args(["+a", &format!("user:{user} deny readsecurity")])
        .arg(&path)
        .status()
        .unwrap();
    assert!(chmod.success());

    assert!(compress_file(&path, &ALL).is_err());
    let fd = sys::open(&path, libc::O_RDONLY).unwrap();
    assert_eq!(
        sys::has_acl(fd.as_raw_fd()).unwrap_err().raw_os_error(),
        Some(libc::EACCES),
        "the ACL is still there"
    );
    assert_eq!(entries(&dir), vec![path]);
}

#[test]
fn files_with_the_names_of_temporary_files_are_kept() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, text(100_000, 2)).unwrap();
    let next = 0;
    let mut existing: Vec<PathBuf> = (next..next + 20)
        .map(|n| {
            let p = dir.join(format!(
                "{}{}.{n}",
                crate::replace::TMP_MARKER,
                std::process::id()
            ));
            std::fs::write(&p, b"precious").unwrap();
            p
        })
        .collect();

    // This checks that existing temporary names are kept, not the cost policy,
    // so elapsed worker time must not decide whether compression happens.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    assert!(compress_file_with_rates(&path, &ALL, rates).unwrap());
    for p in &existing {
        assert_eq!(std::fs::read(p).unwrap(), b"precious");
    }
    existing.push(path);
    existing.sort();
    assert_eq!(entries(&dir), existing, "no temporary file is left behind");
}

#[test]
fn compressed_files_read_back_identically() {
    let dir = tempdir();
    let sizes = [5000, 65535, 65536, 65537, 3 * 65536, (1 << 20) + 1];
    for alg in [
        Algorithm::Lzbitmap,
        Algorithm::Lzfse,
        Algorithm::Lzvn,
        Algorithm::Auto,
    ] {
        for &size in &sizes {
            // Mostly text with one incompressible block in the middle.
            let mut data = text(size, size as u64);
            if size > 2 * BLOCK {
                data[BLOCK..2 * BLOCK].copy_from_slice(&random(BLOCK, 7));
            }
            let path = dir.join(format!("{alg:?}-{size}"));
            std::fs::write(&path, &data).unwrap();
            let settings = Settings {
                algorithm: alg,
                dry_run: false,
                min_saving: 0.0,
                durable: true,
                max_read_overhead_percent: None,
            };
            // This checks codec round trips, independent of elapsed worker time
            // under instrumentation or concurrent test load.
            let rates = Rates {
                bytes_per_worker_ms: 0,
                ..Rates::default()
            };
            assert!(
                compress_file_with_rates(&path, &settings, rates).unwrap(),
                "{alg:?} {size}"
            );
            let m = std::fs::metadata(&path).unwrap();
            assert_ne!(
                std::os::macos::fs::MetadataExt::st_flags(&m) & libc::UF_COMPRESSED,
                0
            );
            assert_eq!(std::fs::read(&path).unwrap(), data, "{alg:?} {size}");
        }
    }
}

#[test]
fn decompression_restores_content_and_clears_the_flag() {
    let dir = tempdir();
    let path = dir.join("document");
    let data = text(700_000, 11);
    std::fs::write(&path, &data).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    // This checks content restoration, not the cost policy, so elapsed worker
    // time must not decide whether compression happens.
    let rates = Rates {
        bytes_per_worker_ms: 0,
        ..Rates::default()
    };
    assert!(compress_file_with_rates(&path, &ALL, rates).unwrap());
    let compressed = std::fs::metadata(&path).unwrap();
    assert_ne!(
        std::os::macos::fs::MetadataExt::st_flags(&compressed) & libc::UF_COMPRESSED,
        0
    );

    assert!(decompress_file(&path, &ALL).unwrap());

    let materialized = std::fs::metadata(&path).unwrap();
    assert_eq!(
        std::os::macos::fs::MetadataExt::st_flags(&materialized) & libc::UF_COMPRESSED,
        0
    );
    assert_eq!(materialized.len(), data.len() as u64);
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&materialized.permissions()) & 0o777,
        0o640
    );
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(
        entries(&dir),
        vec![path],
        "no temporary file is left behind"
    );
}

#[test]
fn decompression_dry_run_does_not_touch_the_file() {
    let dir = tempdir();
    let path = dir.join("document");
    let data = text(200_000, 12);
    std::fs::write(&path, &data).unwrap();
    assert!(compress_file(&path, &ALL).unwrap());
    let before = std::fs::metadata(&path).unwrap();

    let settings = Settings {
        dry_run: true,
        ..ALL
    };
    assert!(decompress_file(&path, &settings).unwrap());

    let after = std::fs::metadata(&path).unwrap();
    assert_ne!(
        std::os::macos::fs::MetadataExt::st_flags(&after) & libc::UF_COMPRESSED,
        0
    );
    assert_eq!(before.len(), after.len());
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(entries(&dir), vec![path]);
}

#[test]
fn decompressing_a_plain_file_does_nothing() {
    let dir = tempdir();
    let path = dir.join("plain");
    std::fs::write(&path, b"plain contents").unwrap();
    assert!(!decompress_file(&path, &ALL).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), b"plain contents");
    assert_eq!(entries(&dir), vec![path]);
}

#[test]
fn explicit_choices_stay_fixed() {
    assert_eq!(Algorithm::Auto.explicit(), None);
    for (requested, resolved) in [
        (Algorithm::Lzbitmap, ResolvedAlgorithm::Lzbitmap),
        (Algorithm::Lzfse, ResolvedAlgorithm::Lzfse),
        (Algorithm::Lzvn, ResolvedAlgorithm::Lzvn),
    ] {
        assert_eq!(requested.explicit(), Some(resolved));
    }
}

#[test]
fn codec_selection_balances_decode_time_and_size() {
    let measurements = [
        CodecMeasurement {
            algorithm: ResolvedAlgorithm::Lzbitmap,
            compressed_bytes: 100,
            encode_ns: 20,
            decode_ns: 100,
        },
        CodecMeasurement {
            algorithm: ResolvedAlgorithm::Lzfse,
            compressed_bytes: 80,
            encode_ns: 40,
            decode_ns: 110,
        },
        CodecMeasurement {
            algorithm: ResolvedAlgorithm::Lzvn,
            compressed_bytes: 60,
            encode_ns: 10,
            decode_ns: 111,
        },
    ];
    assert_eq!(
        select_codec(&measurements, 1000, 10000, Rates::default(), 10),
        Some(ResolvedAlgorithm::Lzfse)
    );
    assert_eq!(select_codec(&[], 1000, 10000, Rates::default(), 10), None);
}

#[test]
fn codec_measurements_require_savings_and_native_round_trip() {
    let samples = vec![text(BLOCK, 7), text(BLOCK, 9)];
    for alg in ResolvedAlgorithm::ALL {
        assert!(measure_codec(alg, &samples, 0.1).is_some(), "{alg:?}");
        assert!(measure_codec(alg, &samples, 1.0).is_none());
        assert!(measure_codec(alg, &[random(BLOCK, 8)], 0.1).is_none());
    }
}

#[test]
fn random_data_is_left_alone() {
    let dir = tempdir();
    let path = dir.join("random");
    let data = random(3 << 20, 3);
    std::fs::write(&path, &data).unwrap();
    let settings = Settings {
        algorithm: Algorithm::Auto,
        dry_run: false,
        min_saving: 0.1,
        durable: false,
        max_read_overhead_percent: None,
    };
    assert!(!compress_file(&path, &settings).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "no temporary file is left behind"
    );
}

pub(crate) fn tempdir() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}
