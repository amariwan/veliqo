use super::*;

fn tempdir(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "veliqo-cache-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn saving_does_not_write_through_a_symlink() {
    let dir = tempdir("symlink");
    let valuable = dir.join("valuable");
    std::fs::write(&valuable, b"precious").unwrap();
    let path = dir.join("incompressible");
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::os::unix::fs::symlink(&valuable, &tmp).unwrap();
    assert!(
        IncompressibleCache::load(Some(path.clone()), 1)
            .save()
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&valuable).unwrap(), "precious");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_cache_is_reported_and_preserved() {
    let dir = tempdir("malformed");
    let path = dir.join("incompressible");
    let original = b"veliqo-incomp-1truncated";
    std::fs::write(&path, original).unwrap();
    let cache = IncompressibleCache::load(Some(path.clone()), 1);
    assert_eq!(
        cache.load_error().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(cache.save().is_err());
    assert_eq!(std::fs::read(path).unwrap(), original);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn loading_a_symlink_does_not_replace_it_or_its_target() {
    let dir = tempdir("load-symlink");
    let target = dir.join("target");
    let path = dir.join("incompressible");
    std::fs::write(&target, b"precious").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let cache = IncompressibleCache::load(Some(path.clone()), 1);
    assert!(cache.load_error().is_some());
    assert!(cache.save().is_err());
    assert!(
        std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(target).unwrap(), b"precious");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn round_trip_and_settings_filter() {
    let dir = tempdir("roundtrip");
    let path = dir.join("incompressible");
    let key = IncompressibleKey {
        dev: 1,
        ino: 2,
        ctime_sec: 3,
        ctime_nsec: 4,
        size: 5,
    };
    let cache = IncompressibleCache::load(Some(path.clone()), 42);
    cache.insert(key);
    cache.save().unwrap();
    let loaded = IncompressibleCache::load(Some(path.clone()), 42);
    assert!(loaded.contains(key));
    // Different settings invalidate.
    let other = IncompressibleCache::load(Some(path.clone()), 99);
    assert!(!other.contains(key));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn any_identity_change_invalidates_an_entry() {
    let dir = tempdir("identity");
    let path = dir.join("incompressible");
    let key = IncompressibleKey {
        dev: 1,
        ino: 2,
        ctime_sec: 3,
        ctime_nsec: 4,
        size: 5,
    };
    let cache = IncompressibleCache::load(Some(path.clone()), 7);
    cache.insert(key);
    cache.save().unwrap();
    let variants = [
        IncompressibleKey { dev: 9, ..key },
        IncompressibleKey { ino: 9, ..key },
        IncompressibleKey {
            ctime_sec: 9,
            ..key
        },
        IncompressibleKey {
            ctime_nsec: 9,
            ..key
        },
        IncompressibleKey { size: 9, ..key },
    ];
    let cache = IncompressibleCache::load(Some(path.clone()), 7);
    assert!(cache.contains(key));
    for variant in variants {
        assert_ne!(variant, key);
        assert!(!cache.contains(variant), "{variant:?} must miss");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_path_is_platform_consistent() {
    // Just ensure it doesn't panic and is Some when HOME/LOCALAPPDATA is set.
    let p = default_cache_path();
    if std::env::var_os("HOME").is_some() || std::env::var_os("LOCALAPPDATA").is_some() {
        assert!(p.is_some());
    }
}
