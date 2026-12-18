use super::*;

fn tempdir() -> PathBuf {
    loop {
        let id = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("veliqo-fp-test-{}-{id}", std::process::id()));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn key() -> FingerprintKey {
    FingerprintKey {
        dev: 2,
        ino: 4,
        size: 128,
        ctime: (-1, 23),
        mtime: (3, 45),
        generation: 7,
    }
}

#[test]
fn round_trip_requires_all_identity_markers() {
    let dir = tempdir();
    let path = dir.join("index");
    let index = FingerprintIndex::load(Some(path.clone())).unwrap();
    index.insert(key(), [9; 32]);
    index.insert(
        FingerprintKey {
            generation: 0,
            ..key()
        },
        [1; 32],
    );
    index.save().unwrap();
    let index = FingerprintIndex::load(Some(path)).unwrap();
    assert_eq!(index.get(key()), Some([9; 32]));
    for changed in [
        FingerprintKey { dev: 3, ..key() },
        FingerprintKey { ino: 5, ..key() },
        FingerprintKey { size: 129, ..key() },
        FingerprintKey {
            ctime: (-1, 24),
            ..key()
        },
        FingerprintKey {
            mtime: (3, 46),
            ..key()
        },
        FingerprintKey {
            generation: 8,
            ..key()
        },
        FingerprintKey {
            generation: 0,
            ..key()
        },
    ] {
        assert_eq!(index.get(changed), None);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_index_is_rejected_and_preserved() {
    let dir = tempdir();
    let path = dir.join("index");
    let index = FingerprintIndex::load(Some(path.clone())).unwrap();
    index.insert(key(), [9; 32]);
    index.save().unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    assert!(FingerprintIndex::load(Some(path.clone())).is_err());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn index_does_not_follow_symlinks() {
    let dir = tempdir();
    let target = dir.join("target");
    let path = dir.join("index");
    std::fs::write(&target, b"untouched").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(FingerprintIndex::load(Some(path)).is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"untouched");
    std::fs::remove_dir_all(dir).unwrap();
}
