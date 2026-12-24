use super::*;
use crate::compress::tests::{scanned, scanned_dir, tempdir};
use crate::replace::TouchedDirs;

#[test]
fn native_hashing_obeys_shared_buffer_and_read_limits() {
    let root = tempdir();
    let paths: Vec<_> = (0..4).map(|i| root.join(format!("file-{i}"))).collect();
    for path in &paths {
        std::fs::write(path, vec![42; 256 * 1024]).unwrap();
    }
    let scan = Scan {
        dirs: scanned_dir(&paths[0]),
        files: paths.iter().map(|path| scanned(path)).collect(),
    };
    let mut hashed = Hashed::default();
    hashed.set_budget(64 * 1024, 1);
    let digests: Vec<_> = scan
        .files
        .par_iter()
        .map(|file| hash(&scan, file, Part::All, &hashed, None, None).unwrap())
        .collect();
    assert!(digests.iter().all(|digest| *digest == digests[0]));
    let usage = hashed.budget.as_ref().unwrap().usage().unwrap();
    assert_eq!(usage.peak_memory_bytes, 64 * 1024);
    assert_eq!(usage.peak_reads, 1);
    hashed.set_budget(1, 0);
    assert!(hash(&scan, &scan.files[0], Part::All, &hashed, None, None).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

fn clone_over(
    source: &std::path::Path,
    source_id: Identity,
    target: &std::path::Path,
) -> io::Result<()> {
    let dirs = scanned_dir(target);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched)?;
    let fd = sys::open(source, libc::O_RDONLY)?;
    let cloned = replace_with_clone(&fd, source_id, &dir, &scanned(target), false)?;
    assert!(matches!(cloned.replaced, Replaced::Clean));
    Ok(())
}

#[test]
fn hashing_failures_are_counted() {
    let root = tempdir();
    let first = root.join("first");
    let second = root.join("second");
    std::fs::write(&first, b"same content").unwrap();
    std::fs::write(&second, b"same content").unwrap();
    let scan = Scan {
        dirs: scanned_dir(&first),
        files: vec![scanned(&first), scanned(&second)],
    };
    std::fs::remove_file(first).unwrap();
    let hashed = Hashed::default();
    assert!(content_groups(&scan, 1, &hashed).is_empty());
    assert_eq!(hashed.errors.load(Ordering::Relaxed), 1);
}

#[test]
fn full_hashes_are_reused_only_for_unchanged_files() {
    let root = tempdir();
    let first = root.join("first");
    let second = root.join("second");
    let index_path = root.join("fingerprints");
    let data = vec![42; 64 * 1024];
    std::fs::write(&first, &data).unwrap();
    std::fs::write(&second, &data).unwrap();
    let scan = Scan {
        dirs: scanned_dir(&first),
        files: vec![scanned(&first), scanned(&second)],
    };
    let index = FingerprintIndex::load(Some(index_path.clone())).unwrap();
    let first_run = Hashed::default();
    assert_eq!(
        content_groups_indexed(&scan, 1, &first_run, Some(&index)).len(),
        1
    );
    assert_eq!(first_run.fingerprint_hits.load(Ordering::Relaxed), 0);
    index.save().unwrap();
    let index = FingerprintIndex::load(Some(index_path)).unwrap();
    let second_run = Hashed::default();
    assert_eq!(
        content_groups_indexed(&scan, 1, &second_run, Some(&index)).len(),
        1
    );
    assert_eq!(second_run.fingerprint_hits.load(Ordering::Relaxed), 2);
    std::fs::write(&first, vec![7; data.len()]).unwrap();
    assert!(
        hash(
            &scan,
            &scan.files[0],
            Part::All,
            &second_run,
            Some(&index),
            None
        )
        .is_err()
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn plan_hints_reuse_full_hashes_after_descriptor_validation() {
    let root = tempdir();
    let first = root.join("first");
    let second = root.join("second");
    let data = vec![42; 64 * 1024];
    std::fs::write(&first, &data).unwrap();
    std::fs::write(&second, &data).unwrap();
    let scan = Scan {
        dirs: scanned_dir(&first),
        files: vec![scanned(&first), scanned(&second)],
    };
    let hints = [Some(*blake3::hash(&data).as_bytes()); 2];
    let hashed = Hashed::default();
    assert_eq!(
        content_groups_with_plan(&scan, 1, &hashed, None, Some(&hints)).len(),
        1
    );
    assert_eq!(hashed.fingerprint_hits.load(Ordering::Relaxed), 2);
    assert_eq!(hashed.bytes.load(Ordering::Relaxed), 0);
    std::fs::write(&first, vec![7; data.len()]).unwrap();
    assert!(hash(&scan, &scan.files[0], Part::All, &hashed, None, hints[0]).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn refuses_a_source_that_changed_after_comparing() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    std::fs::write(&source, vec![b'a'; 100_000]).unwrap();
    std::fs::write(&target, vec![b'a'; 100_000]).unwrap();
    let source_id = Identity::from(&scanned(&source));
    std::thread::sleep(std::time::Duration::from_millis(10));
    std::fs::write(&source, vec![b'b'; 100_000]).unwrap();

    assert!(clone_over(&source, source_id, &target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), vec![b'a'; 100_000]);
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        2,
        "no temporary file is left behind"
    );
}

#[test]
fn refuses_different_contents_even_when_a_plan_claims_they_match() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    let mut contents = vec![b'a'; 150_000];
    std::fs::write(&source, &contents).unwrap();
    contents[100_000] = b'b';
    std::fs::write(&target, &contents).unwrap();

    let result = clone_over(&source, (&scanned(&source)).into(), &target);
    assert!(result.is_err());
    assert_eq!(std::fs::read(&target).unwrap(), contents);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
}

#[test]
fn clone_keeps_the_targets_metadata() {
    let dir = tempdir();
    let source = dir.join("source");
    let target = dir.join("target");
    std::fs::write(&source, vec![b'a'; 100_000]).unwrap();
    std::fs::write(&target, vec![b'a'; 100_000]).unwrap();
    let fd = sys::open(&target, libc::O_RDONLY).unwrap();
    sys::set_xattr(fd.as_raw_fd(), c"user.test", b"value", 0, 0).unwrap();
    drop(fd);
    std::process::Command::new("chmod")
        .arg("444")
        .arg(&target)
        .status()
        .unwrap();
    std::process::Command::new("touch")
        .args(["-t", "202001020304"])
        .arg(&target)
        .status()
        .unwrap();
    let before = std::fs::symlink_metadata(&target).unwrap();

    clone_over(&source, (&scanned(&source)).into(), &target).unwrap();

    let after = std::fs::symlink_metadata(&target).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_ne!(before.ino(), after.ino());
    assert_eq!(
        (before.mode(), before.mtime(), before.mtime_nsec()),
        (after.mode(), after.mtime(), after.mtime_nsec())
    );
    assert_eq!(before.created().unwrap(), after.created().unwrap());
    let fd = sys::open(&target, libc::O_RDONLY).unwrap();
    let xattrs = sys::list_xattrs(fd.as_raw_fd()).unwrap();
    assert_eq!(xattrs, vec![(c"user.test".to_owned(), b"value".to_vec())]);
    assert_eq!(
        sys::file_attrs(&target).unwrap().private_size,
        0,
        "shares all blocks with the source"
    );
    drop(fd);
    use std::os::unix::fs::{FileExt, PermissionsExt};
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .unwrap();
    writer.write_all_at(b"edited", 4096).unwrap();
    writer.sync_all().unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), vec![b'a'; 100_000]);
    let mut expected = vec![b'a'; 100_000];
    expected[4096..4102].copy_from_slice(b"edited");
    assert_eq!(std::fs::read(&target).unwrap(), expected);
}
