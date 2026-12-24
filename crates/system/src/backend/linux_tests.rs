use super::*;
use crate::backend::NativeBackend;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-linux-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
    fn stamp(&self, path: &Path) -> FileStamp {
        NativeBackend.stamp(&fs::metadata(path).unwrap())
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove test directory: {error}");
        }
    }
}

#[test]
fn filesystem_magic_maps_conservatively() {
    assert_eq!(capabilities_for_type(0x9123_683e).filesystem, "btrfs");
    assert_eq!(
        capabilities_for_type(0x9123_683e).deduplication,
        Support::Conditional
    );
    assert_eq!(capabilities_for_type(0x5846_5342).filesystem, "xfs");
    assert_eq!(
        capabilities_for_type(0x5846_5342).deduplication,
        Support::Conditional
    );
    assert_eq!(capabilities_for_type(0x2fc1_2fc1).filesystem, "zfs");
    assert_eq!(
        capabilities_for_type(0x2fc1_2fc1).deduplication,
        Support::Unsupported
    );
    assert_eq!(
        capabilities_for_type(0xEF53).deduplication,
        Support::Unsupported
    );
    assert_eq!(
        capabilities_for_type(0x1234_5678).deduplication,
        Support::Unsupported
    );
    // Named filesystems that Veliqo never mutates.
    for (magic, name) in [
        (0x0102_1994u32, "tmpfs"),
        (0xF2F5_2010, "f2fs"),
        (0xca45_1a4e, "bcachefs"),
        (0x6573_5546, "fuse"),
        (0x6969, "nfs"),
    ] {
        let caps = capabilities_for_type(magic);
        assert_eq!(caps.filesystem, name);
        assert_eq!(caps.deduplication, Support::Unsupported);
        assert_eq!(caps.compression, Support::Unsupported);
    }
}

#[test]
fn validation_scope_requires_a_private_fixture_inside_the_root() {
    use std::os::unix::fs::PermissionsExt;
    let root = Sandbox::new();
    let fixture = root.0.join("veliqo-native-fixture");
    let other = root.0.join("other");
    fs::create_dir(&fixture).unwrap();
    fs::create_dir(&other).unwrap();
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(fixture.join("file"), b"test").unwrap();
    std::os::unix::fs::symlink(&other, fixture.join("escape")).unwrap();
    assert!(validation_path(&root.0, &root.0, false));
    assert!(!validation_path(&root.0, &root.0, true));
    assert!(validation_path(&root.0, &fixture.join("file"), true));
    assert!(!validation_path(&root.0, &fixture.join("escape"), true));
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!validation_path(&root.0, &fixture.join("file"), true));
}

#[test]
fn kernel_request_matches_linux_abi() {
    assert_eq!(std::mem::size_of::<Request>(), 56);
    assert_eq!(std::mem::offset_of!(Request, dest_fd), 24);
    assert_eq!(std::mem::offset_of!(Request, status), 48);
}

#[test]
fn ranges_must_be_aligned_ordered_and_bounded() {
    let range = DedupeRange {
        source_offset: 4096,
        target_offset: 0,
        length: 4096,
    };
    assert!(valid_ranges(&[range], 8192, 8192, 4096));
    assert!(!valid_ranges(&[], 8192, 8192, 4096));
    assert!(!valid_ranges(&[range, range], 8192, 8192, 4096));
    assert!(!valid_ranges(&[range], 8191, 8192, 4096));
    assert!(!valid_ranges(&[range], 8192, 8192, 0));
    assert!(!valid_ranges(
        &[DedupeRange {
            length: 4095,
            ..range
        }],
        8192,
        8192,
        4096
    ));
    assert!(!valid_ranges(
        &[DedupeRange {
            source_offset: u64::MAX,
            ..range
        }],
        u64::MAX,
        8192,
        4096
    ));
}

#[test]
fn changed_and_linked_files_are_rejected() {
    let dir = Sandbox::new();
    let file = dir.0.join("file");
    fs::write(&file, b"original").unwrap();
    let stamp = dir.stamp(&file);
    fs::write(&file, b"changed length").unwrap();
    assert!(open_checked(&file, false, &stamp, &NativeBackend).is_err());
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(open_checked(&link, false, &dir.stamp(&file), &NativeBackend).is_err());
}

#[test]
fn native_sharing_never_changes_different_content() {
    let dir = Sandbox::new();
    let src = dir.0.join("source");
    let same = dir.0.join("same");
    let different = dir.0.join("different");
    let data = vec![b'a'; 128 * 1024];
    let other = vec![b'b'; data.len()];
    fs::write(&src, &data).unwrap();
    fs::write(&same, &data).unwrap();
    fs::write(&different, &other).unwrap();
    let source = dir.stamp(&src);
    assert_eq!(
        deduplicate(&NativeBackend, (&src, &source), (&src, &source)).unwrap(),
        Deduplication::Unsupported
    );
    if NativeBackend.capabilities(&src).unwrap().deduplication == Support::Conditional {
        let result =
            deduplicate(&NativeBackend, (&src, &source), (&same, &dir.stamp(&same))).unwrap();
        assert!(matches!(
            result,
            Deduplication::Shared { .. } | Deduplication::Unsupported
        ));
        let result = deduplicate(
            &NativeBackend,
            (&src, &dir.stamp(&src)),
            (&different, &dir.stamp(&different)),
        )
        .unwrap();
        assert!(matches!(
            result,
            Deduplication::Different | Deduplication::Unsupported
        ));
    }
    assert_eq!(fs::read(src).unwrap(), data);
    assert_eq!(fs::read(same).unwrap(), data);
    assert_eq!(fs::read(different).unwrap(), other);
}
