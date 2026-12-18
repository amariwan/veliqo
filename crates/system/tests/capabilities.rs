use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use veliqo_domain::filesystem::{FilesystemBackend, Support};
use veliqo_system::NativeBackend;

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-caps-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

#[test]
fn detects_current_volume_and_rejects_directory_reads() {
    let dir = temp_dir();
    let backend = NativeBackend;
    let caps = backend.capabilities(&dir).unwrap();
    assert!(!caps.filesystem.is_empty());
    assert!(backend.open_read(&dir).is_err());
    assert!(backend.open_read_stamped(&dir).is_err());
    if !backend.supports_direct_deduplication() {
        assert_eq!(
            caps.deduplication,
            if cfg!(target_os = "macos") && caps.filesystem == "apfs" {
                Support::Native
            } else {
                Support::Unsupported
            }
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stamped_open_matches_descriptor_and_path_identity() {
    let dir = temp_dir();
    let path = dir.join("file");
    fs::write(&path, b"synthetic data").unwrap();
    let (file, stamp) = NativeBackend.open_read_stamped(&path).unwrap();
    assert_eq!(stamp, NativeBackend.stamp_file(&file).unwrap());
    assert_eq!(stamp, NativeBackend.stamp_path(&path).unwrap());
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}
