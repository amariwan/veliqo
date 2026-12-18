use super::*;
use crate::compress::{self, Algorithm, Outcome, Settings, tests as fixtures};
use crate::replace::{DirFd, Replaced, TouchedDirs};
use std::path::Path;

fn settings() -> Settings {
    Settings {
        algorithm: Algorithm::Lzfse,
        dry_run: false,
        min_saving: 0.0,
        durable: true,
        max_read_overhead_percent: None,
    }
}

fn run(path: &Path) -> io::Result<Replaced> {
    let file = fixtures::scanned(path);
    let dirs = fixtures::scanned_dir(path);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched)?;
    let outcome = compress::prepare(&dir, &file, &settings())?;
    let Outcome::Compressed {
        prepared: Some(prepared),
        ..
    } = outcome
    else {
        return Err(io::Error::other("fixture did not compress"));
    };
    prepared.commit(&file, false).map(|(replaced, _)| replaced)
}

#[test]
fn a_fault_fires_once_and_only_for_its_own_point() {
    fail(Point::Write, libc::EIO);
    assert!(check(Point::Create).is_ok());
    assert!(pending(), "an unrelated point must not consume the fault");
    let error = check(Point::Write).expect_err("the armed point must fail");
    assert_eq!(error.raw_os_error(), Some(libc::EIO));
    assert!(!pending(), "a fault must fire exactly once");
    assert!(check(Point::Write).is_ok());
}

#[test]
fn failures_before_swap_preserve_original() {
    for point in [
        Point::Create,
        Point::Write,
        Point::Metadata,
        Point::ReadBack,
        Point::Sync,
        Point::Swap,
    ] {
        for errno in [libc::EIO, libc::ENOSPC] {
            let root = fixtures::tempdir();
            let path = root.join("file");
            let data = fixtures::text(400_000, 7);
            std::fs::write(&path, &data).unwrap();
            fail(point, errno);
            let result = run(&path);
            let consumed = !pending();
            clear();
            assert!(consumed, "{point:?} was not reached");
            assert!(result.is_err(), "{point:?}: {errno}");
            assert_eq!(std::fs::read(&path).unwrap(), data, "{point:?}");
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1, "{point:?}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn failures_after_swap_keep_both_copies() {
    for point in [Point::Swapped, Point::Cleanup] {
        let root = fixtures::tempdir();
        let path = root.join("file");
        let data = fixtures::text(400_000, 7);
        std::fs::write(&path, &data).unwrap();
        fail(point, libc::EIO);
        let result = run(&path).unwrap();
        let consumed = !pending();
        clear();
        assert!(consumed);
        let Replaced::KeptChanged(saved) = result else {
            panic!("{point:?} must retain the old inode");
        };
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(std::fs::read(saved).unwrap(), data);
        std::fs::remove_dir_all(root).unwrap();
    }
}

// The test executable alone contains this hook. Exiting skips destructors.
#[test]
fn crash_child() {
    let Ok(point) = std::env::var("VELIQO_TEST_CRASH_POINT") else {
        return;
    };
    let path = std::path::PathBuf::from(std::env::var_os("VELIQO_TEST_CRASH_FILE").unwrap());
    let point = match point.as_str() {
        "create" => Point::Create,
        "write" => Point::Write,
        "readback" => Point::ReadBack,
        "metadata" => Point::Metadata,
        "sync" => Point::Sync,
        "swap" => Point::Swap,
        "swapped" => Point::Swapped,
        "cleanup" => Point::Cleanup,
        _ => panic!("unknown crash point"),
    };
    crash(point);
    let _ = run(&path);
    panic!("crash point was not reached");
}

#[test]
fn process_death_at_each_native_boundary_preserves_content() {
    for point in [
        "create", "write", "readback", "metadata", "sync", "swap", "swapped", "cleanup",
    ] {
        let root = fixtures::tempdir();
        let path = root.join("file");
        let data = fixtures::text(400_000, 7);
        std::fs::write(&path, &data).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "faults::tests::crash_child"])
            .env("VELIQO_TEST_CRASH_POINT", point)
            .env("VELIQO_TEST_CRASH_FILE", &path)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(91), "{point}");
        assert_eq!(std::fs::read(&path).unwrap(), data, "{point}");
        if matches!(point, "swapped" | "cleanup") {
            let entries: Vec<_> = std::fs::read_dir(&root)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|entry| entry != &path)
                .collect();
            assert_eq!(entries.len(), 1, "{point}: original must remain available");
            assert_eq!(std::fs::read(&entries[0]).unwrap(), data, "{point}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
