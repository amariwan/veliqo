//! Native filesystem tests. Every mutation is confined to a newly created
//! directory on VELIQO_TEST_ROOT or the system temporary filesystem.
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use veliqo::{
    domain::filesystem::{FilesystemBackend, Support},
    system::NativeBackend,
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::var_os("VELIQO_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        loop {
            let path = root.join(format!(
                "veliqo-native-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
                    }
                    return Self(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove test directory {:?}: {error}", self.0);
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_validation_requested() -> bool {
    cfg!(all(feature = "native-fs-validation", debug_assertions))
        && std::env::var_os("VELIQO_NATIVE_VALIDATION_ROOT").is_some()
}

// Used only by the Linux/Windows-gated tests below.
#[allow(dead_code)]
fn data() -> Vec<u8> {
    let mut state = 0x1234_5678u64;
    (0..1024 * 1024 + 17)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

#[test]
fn volume_capabilities_match_required_native_filesystem() {
    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    let features = NativeBackend.volume_features(&sandbox.0).unwrap();
    assert!(!NativeBackend.volume_id(&sandbox.0).unwrap().is_empty());
    if let Some(expected) = std::env::var_os("VELIQO_TEST_REQUIRE_FS") {
        assert_eq!(
            caps.filesystem,
            expected.to_string_lossy().to_ascii_lowercase()
        );
        if expected == "apfs" {
            assert_eq!(caps.compression, Support::Native);
        }
    }
    #[cfg(target_os = "windows")]
    {
        assert_eq!(caps.deduplication, Support::Unsupported);
        if caps.filesystem == "ntfs" {
            assert_eq!(features.compression, Support::Conditional);
            assert_eq!(features.named_streams, Some(true));
            assert_eq!(features.persistent_acls, Some(true));
        }
        if caps.filesystem == "refs" {
            assert_eq!(features.block_clone, Support::Conditional);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if caps.filesystem == "btrfs" || caps.filesystem == "xfs" {
            let validation = cfg!(all(feature = "native-fs-validation", debug_assertions))
                && std::env::var_os("VELIQO_NATIVE_VALIDATION_ROOT").is_some();
            let expected = if validation {
                Support::Conditional
            } else {
                Support::Unsupported
            };
            assert_eq!(caps.deduplication, expected);
            assert_eq!(features.block_clone, expected);
        } else {
            assert_eq!(caps.deduplication, Support::Unsupported);
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let _ = (features, Support::Unsupported);
}

#[cfg(target_os = "linux")]
#[test]
fn sparse_plan_reads_only_allocated_zero_ranges() {
    use std::io::Write;
    use veliqo::core::sparse::{self, Limits};
    use veliqo::domain::filesystem::StorageExtent;

    let sandbox = Sandbox::new();
    let path = sandbox.0.join("sparse");
    let mut file = fs::File::create(&path).unwrap();
    let mut content = vec![0_u8; 3 * 4096];
    content[4096..8192].fill(0x71);
    file.write_all(&content).unwrap();
    file.sync_all().unwrap();
    let extents = NativeBackend.storage_extents(&file).unwrap();
    if extents.is_none() {
        assert!(std::env::var_os("VELIQO_TEST_REQUIRE_FS").is_none());
        return;
    }
    let plan = sparse::plan(&path, &NativeBackend, Limits::default(), &|| false).unwrap();
    assert!(plan.complete);
    assert!(plan.allocated_bytes.is_some());
    assert_eq!(plan.candidate_bytes, 8192);
    assert!(plan.ranges.iter().all(|range| {
        let start = range.offset as usize;
        let end = start + range.length as usize;
        content[start..end].iter().all(|byte| *byte == 0)
    }));
    let mapped: Vec<StorageExtent> = extents.unwrap();
    assert!(
        plan.ranges
            .iter()
            .all(|range| mapped.iter().any(|extent| !extent.shared
                && range.offset >= extent.offset
                && range.offset + range.length <= extent.offset + extent.length))
    );
    assert_eq!(fs::read(&path).unwrap(), content);
}

#[cfg(target_os = "linux")]
#[test]
fn sharing_preserves_metadata_and_reports_distinct_allocation() {
    use std::{
        ffi::CString,
        os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        },
    };
    use veliqo::domain::filesystem::Deduplication;

    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    if caps.deduplication != Support::Conditional {
        assert!(std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_none());
        return;
    }
    let source = sandbox.0.join("source");
    let target = sandbox.0.join("target");
    let content = data();
    for path in [&source, &target] {
        fs::write(path, &content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
        fs::File::open(path).unwrap().sync_all().unwrap();
    }
    let name = CString::new("user.veliqo-test").unwrap();
    let path = CString::new(target.as_os_str().as_bytes()).unwrap();
    let value = b"preserve this attribute";
    // The test owns the file and uses the Linux user xattr namespace.
    let xattr = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    assert_eq!(xattr, 0, "{}", std::io::Error::last_os_error());
    let before = fs::metadata(&target).unwrap();
    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    let target_stamp = NativeBackend.stamp_path(&target).unwrap();
    let result = NativeBackend
        .deduplicate((&source, &source_stamp), (&target, &target_stamp))
        .unwrap();
    assert_eq!(
        result,
        Deduplication::Shared {
            bytes: content.len() as u64
        }
    );
    let after = fs::metadata(&target).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.mode(), after.mode());
    assert_eq!(before.uid(), after.uid());
    assert_eq!(before.gid(), after.gid());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    let mut buffer = [0u8; 128];
    let length = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    assert!(length >= 0);
    assert_eq!(&buffer[..length as usize], value);
    assert_eq!(fs::read(&source).unwrap(), content);
    assert_eq!(fs::read(&target).unwrap(), content);
    fs::File::open(&target).unwrap().sync_all().unwrap();
    let usage = NativeBackend
        .storage_usage(&fs::File::open(&target).unwrap())
        .unwrap();
    assert!(usage.allocated_bytes.is_some());
    assert!(
        usage.shared_logical_bytes.is_some_and(|bytes| bytes > 0),
        "{usage:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cancellation_and_concurrent_changes_leave_contents_intact() {
    use veliqo::domain::filesystem::{DedupeRange, Deduplication, ShareStop};
    let sandbox = Sandbox::new();
    let source = sandbox.0.join("source");
    let target = sandbox.0.join("target");
    let content = data();
    fs::write(&source, &content).unwrap();
    fs::write(&target, &content).unwrap();
    let Some(alignment) = NativeBackend.dedupe_range_alignment(&source).unwrap() else {
        assert!(std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_none());
        return;
    };
    let ranges = [
        DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: alignment,
        },
        DedupeRange {
            source_offset: alignment,
            target_offset: alignment,
            length: alignment,
        },
    ];
    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    let target_stamp = NativeBackend.stamp_path(&target).unwrap();
    let calls = AtomicU64::new(0);
    let result = NativeBackend
        .deduplicate_ranges(
            (&source, &source_stamp),
            (&target, &target_stamp),
            &ranges,
            &|| calls.fetch_add(1, Ordering::Relaxed) > 0,
        )
        .unwrap();
    assert_eq!(
        result,
        Deduplication::Partial {
            bytes: alignment,
            reason: ShareStop::Cancelled,
        }
    );
    assert_eq!(fs::read(&target).unwrap(), content);

    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    let target_stamp = NativeBackend.stamp_path(&target).unwrap();
    let calls = AtomicU64::new(0);
    let _ = NativeBackend
        .deduplicate_ranges(
            (&source, &source_stamp),
            (&target, &target_stamp),
            &ranges,
            &|| {
                if calls.fetch_add(1, Ordering::Relaxed) == 1 {
                    fs::write(&target, b"concurrent edit").unwrap();
                }
                false
            },
        )
        .unwrap();
    assert_eq!(fs::read(&source).unwrap(), content);
    assert_eq!(fs::read(&target).unwrap(), b"concurrent edit");
}

#[cfg(target_os = "linux")]
#[test]
fn links_and_invalid_ranges_are_rejected() {
    use std::os::unix::fs::symlink;
    use veliqo::domain::filesystem::DedupeRange;
    let sandbox = Sandbox::new();
    let source = sandbox.0.join("source");
    let target = sandbox.0.join("target");
    let link = sandbox.0.join("link");
    let content = data();
    fs::write(&source, &content).unwrap();
    fs::write(&target, &content).unwrap();
    symlink(&source, &link).unwrap();
    assert!(NativeBackend.open_read(&link).is_err());
    assert!(NativeBackend.open_read_stamped(&link).is_err());
    let Some(alignment) = NativeBackend.dedupe_range_alignment(&source).unwrap() else {
        assert!(std::env::var_os("VELIQO_TEST_REQUIRE_DEDUPE").is_none());
        return;
    };
    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    let target_stamp = NativeBackend.stamp_path(&target).unwrap();
    assert!(
        NativeBackend
            .deduplicate_ranges(
                (&source, &source_stamp),
                (&target, &target_stamp),
                &[DedupeRange {
                    source_offset: 1,
                    target_offset: 0,
                    length: alignment
                }],
                &|| false,
            )
            .is_err()
    );
    fs::hard_link(&target, sandbox.0.join("hardlink")).unwrap();
    assert!(
        NativeBackend
            .deduplicate_ranges(
                (&source, &source_stamp),
                (&target, &target_stamp),
                &[DedupeRange {
                    source_offset: 0,
                    target_offset: 0,
                    length: alignment
                }],
                &|| false,
            )
            .is_err()
    );
    assert_eq!(fs::read(&target).unwrap(), content);
}

#[cfg(target_os = "linux")]
#[test]
fn btrfs_compression_process_exit_keeps_source() {
    use std::{process::Command, sync::atomic::AtomicU64};

    // Exit without running destructors after the kernel has created scratch
    // inodes and the copy has started. O_TMPFILE must leave no named files.
    if let Some(source) = std::env::var_os("VELIQO_BTRFS_CRASH_SOURCE") {
        let directory = std::env::var_os("VELIQO_BTRFS_CRASH_DIRECTORY").unwrap();
        let calls = AtomicU64::new(0);
        let _ = NativeBackend.evaluate_btrfs_compression(
            &PathBuf::from(source),
            &PathBuf::from(directory),
            2 << 20,
            &|| {
                if calls.fetch_add(1, Ordering::Relaxed) == 3 {
                    std::process::exit(42);
                }
                false
            },
        );
        std::process::exit(43);
    }

    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    if caps.filesystem != "btrfs" || caps.deduplication != Support::Conditional {
        return;
    }
    let source = sandbox.0.join("source");
    let content = vec![b'a'; 1024 * 1024];
    fs::write(&source, &content).unwrap();
    fs::File::open(&source).unwrap().sync_all().unwrap();
    let stamp = NativeBackend.stamp_path(&source).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "btrfs_compression_process_exit_keeps_source"])
        .env("VELIQO_BTRFS_CRASH_SOURCE", &source)
        .env("VELIQO_BTRFS_CRASH_DIRECTORY", &sandbox.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    assert_eq!(NativeBackend.stamp_path(&source).unwrap(), stamp);
    assert_eq!(fs::read(&source).unwrap(), content);
    assert_eq!(fs::read_dir(&sandbox.0).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn btrfs_compression_trial_preserves_shared_source() {
    use std::{io::ErrorKind, sync::atomic::AtomicU64};
    use veliqo::domain::filesystem::Deduplication;
    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    let source = sandbox.0.join("source");
    let target = sandbox.0.join("target");
    let content = vec![b'a'; 1024 * 1024];
    fs::write(&source, &content).unwrap();
    fs::write(&target, &content).unwrap();
    if caps.filesystem != "btrfs" || caps.deduplication != Support::Conditional {
        assert_eq!(
            NativeBackend
                .evaluate_btrfs_compression(&source, &sandbox.0, 2 << 20, &|| false)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        return;
    }
    fs::File::open(&source).unwrap().sync_all().unwrap();
    fs::File::open(&target).unwrap().sync_all().unwrap();
    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    let target_stamp = NativeBackend.stamp_path(&target).unwrap();
    assert!(matches!(
        NativeBackend
            .deduplicate((&source, &source_stamp), (&target, &target_stamp))
            .unwrap(),
        Deduplication::Shared { .. }
    ));
    let stamp = NativeBackend.stamp_path(&source).unwrap();
    let evaluation = NativeBackend
        .evaluate_btrfs_compression(&source, &sandbox.0, 2 << 20, &|| false)
        .unwrap();
    assert_eq!(evaluation.logical_bytes, content.len() as u64);
    assert!(evaluation.uncompressed_allocated_bytes.is_some());
    assert!(
        evaluation
            .encoded_logical_bytes
            .is_some_and(|bytes| bytes > 0)
    );
    assert_eq!(evaluation.compressed_allocated_bytes, None);
    if std::env::var_os("VELIQO_TEST_REQUIRE_BTRFS_DISK_ACCOUNTING").is_some() {
        let plain = evaluation.uncompressed_backing_extent_bytes.unwrap();
        let compressed = evaluation.compressed_backing_extent_bytes.unwrap();
        assert!(compressed < plain, "{evaluation:?}");
    }
    let calls = AtomicU64::new(0);
    let error = NativeBackend
        .evaluate_btrfs_compression(&source, &sandbox.0, 2 << 20, &|| {
            calls.fetch_add(1, Ordering::Relaxed) == 1
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert_eq!(NativeBackend.stamp_path(&source).unwrap(), stamp);
    assert_eq!(fs::read(&source).unwrap(), content);
    assert_eq!(fs::read(&target).unwrap(), content);
    assert_eq!(fs::read_dir(&sandbox.0).unwrap().count(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn btrfs_snapshot_retains_shared_extents() {
    let Some(snapshot) = std::env::var_os("VELIQO_TEST_SNAPSHOT_ROOT") else {
        return;
    };
    let original = PathBuf::from(std::env::var_os("VELIQO_TEST_SUBVOL_ROOT").unwrap());
    let snapshot = PathBuf::from(snapshot);
    assert_eq!(
        NativeBackend.volume_id(&original).unwrap(),
        NativeBackend.volume_id(&snapshot).unwrap()
    );
    let original = fs::File::open(original.join("fixture")).unwrap();
    let snapshot = fs::File::open(snapshot.join("fixture")).unwrap();
    let a = NativeBackend.storage_usage(&original).unwrap();
    let b = NativeBackend.storage_usage(&snapshot).unwrap();
    assert!(
        a.shared_logical_bytes.is_some_and(|bytes| bytes > 0),
        "{a:?}"
    );
    assert!(
        b.shared_logical_bytes.is_some_and(|bytes| bytes > 0),
        "{b:?}"
    );
    if std::env::var_os("VELIQO_TEST_REQUIRE_BTRFS_DISK_ACCOUNTING").is_some() {
        assert!(
            a.backing_extent_bytes.is_some_and(|bytes| bytes > 0),
            "{a:?}"
        );
        assert_eq!(a.backing_extent_bytes, b.backing_extent_bytes);
    }
}

#[cfg(target_os = "windows")]
fn security_descriptor(file: &fs::File) -> Vec<u32> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
        OWNER_SECURITY_INFORMATION,
    };
    let flags = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0;
    unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle() as _,
            flags,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert!(needed > 0);
    let mut descriptor = vec![0u32; (needed as usize).div_ceil(4)];
    let ok = unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle() as _,
            flags,
            descriptor.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    descriptor
}

#[cfg(target_os = "windows")]
#[test]
fn windows_inspection_preserves_streams_and_metadata() {
    use std::os::windows::fs::MetadataExt;
    use veliqo::domain::filesystem::{CompressionState, Deduplication};
    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    let source = sandbox.0.join("source");
    let target = sandbox.0.join("target");
    let content = data();
    fs::write(&source, &content).unwrap();
    fs::write(&target, &content).unwrap();
    let mut stream = target.as_os_str().to_os_string();
    stream.push(":veliqo-test");
    if caps.filesystem == "ntfs" {
        fs::write(&stream, b"alternate stream").unwrap();
    }
    let before = fs::metadata(&target).unwrap();
    let security_before = security_descriptor(&fs::File::open(&target).unwrap());
    let stamp = NativeBackend.stamp_path(&target).unwrap();
    assert_eq!(
        stamp,
        NativeBackend
            .stamp_file(&NativeBackend.open_read(&target).unwrap())
            .unwrap()
    );
    let file = NativeBackend.open_read(&target).unwrap();
    let state = NativeBackend.compression_state(&file).unwrap();
    if caps.filesystem == "ntfs" {
        assert!(matches!(
            state,
            CompressionState::Disabled | CompressionState::Enabled
        ));
    }
    assert!(
        NativeBackend
            .storage_usage(&file)
            .unwrap()
            .allocated_bytes
            .is_some()
    );
    let source_stamp = NativeBackend.stamp_path(&source).unwrap();
    assert_eq!(
        NativeBackend
            .deduplicate((&source, &source_stamp), (&target, &stamp))
            .unwrap(),
        Deduplication::Unsupported
    );
    let after = fs::metadata(&target).unwrap();
    assert_eq!(
        security_before,
        security_descriptor(&fs::File::open(&target).unwrap())
    );
    assert_eq!(before.file_attributes(), after.file_attributes());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert_eq!(fs::read(&target).unwrap(), content);
    if caps.filesystem == "ntfs" {
        assert_eq!(fs::read(&stream).unwrap(), b"alternate stream");
    }
}

#[cfg(target_os = "windows")]
#[test]
fn windows_links_and_sparse_files_are_handled_conservatively() {
    use std::os::windows::fs::MetadataExt;
    use std::{os::windows::io::AsRawHandle, ptr};
    use veliqo::domain::filesystem::CompressionState;
    use windows_sys::Win32::{
        Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE,
        System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE},
    };

    let sandbox = Sandbox::new();
    if NativeBackend.capabilities(&sandbox.0).unwrap().filesystem != "ntfs" {
        return;
    }
    let source = sandbox.0.join("source");
    let hardlink = sandbox.0.join("hardlink");
    let symlink = sandbox.0.join("symlink");
    let sparse = sandbox.0.join("sparse");
    let scratch = sandbox.0.join("scratch");
    fs::write(&source, b"preserved content").unwrap();
    fs::hard_link(&source, &hardlink).unwrap();
    assert_eq!(
        NativeBackend.stamp_path(&source).unwrap().id,
        NativeBackend.stamp_path(&hardlink).unwrap().id
    );
    match std::os::windows::fs::symlink_file(&source, &symlink) {
        Ok(()) => {
            assert!(NativeBackend.open_read(&symlink).is_err());
            assert!(NativeBackend.stage_block_clone(&symlink, &scratch).is_err());
        }
        Err(error)
            if error.raw_os_error() == Some(1314)
                || error.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            eprintln!("symlink test requires Windows symlink privileges: {error}");
        }
        Err(error) => panic!("cannot create test symlink: {error}"),
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&sparse)
        .unwrap();
    let mut returned = 0;
    // The test owns this file; a null input enables the sparse flag.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    file.set_len(1 << 20).unwrap();
    assert_ne!(
        file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
        0
    );
    assert_eq!(
        NativeBackend.compression_state(&file).unwrap(),
        CompressionState::Disabled
    );
    drop(file);
    assert!(NativeBackend.stage_block_clone(&sparse, &scratch).is_err());
    assert!(
        NativeBackend
            .evaluate_ntfs_compression(&sparse, &scratch, 2 << 20, &|| false)
            .is_err()
    );
    assert!(!scratch.exists());
    assert_eq!(fs::read(&source).unwrap(), b"preserved content");
    assert_eq!(fs::read(&hardlink).unwrap(), b"preserved content");
}

#[cfg(target_os = "windows")]
#[test]
fn windows_ntfs_compression_trial_is_isolated_and_cancellable() {
    if !windows_validation_requested() {
        return;
    }
    use std::{io::ErrorKind, sync::atomic::AtomicBool};
    let sandbox = Sandbox::new();
    if NativeBackend
        .volume_features(&sandbox.0)
        .unwrap()
        .compression
        != Support::Conditional
    {
        return;
    }
    let source = sandbox.0.join("source");
    let scratch = sandbox.0.join("scratch");
    let content = vec![b'a'; 1024 * 1024];
    fs::write(&source, &content).unwrap();
    let security = security_descriptor(&fs::File::open(&source).unwrap());
    let before = NativeBackend.stamp_path(&source).unwrap();
    let evaluation = NativeBackend
        .evaluate_ntfs_compression(&source, &scratch, 2 << 20, &|| false)
        .unwrap();
    assert_eq!(evaluation.logical_bytes, content.len() as u64);
    // NTFS can leave compression units uncompressed. The trial reports the
    // filesystem's allocation even when enabling compression saves no space.
    let plain = evaluation.uncompressed_allocated_bytes.unwrap();
    let compressed = evaluation.compressed_allocated_bytes.unwrap();
    assert!(
        plain > 0 && compressed > 0 && compressed <= plain,
        "{evaluation:?}"
    );
    assert!(!scratch.exists());
    let cancelled = AtomicBool::new(false);
    let calls = AtomicU64::new(0);
    let error = NativeBackend
        .evaluate_ntfs_compression(&source, &scratch, 2 << 20, &|| {
            if calls.fetch_add(1, Ordering::Relaxed) == 1 {
                cancelled.store(true, Ordering::Relaxed);
            }
            cancelled.load(Ordering::Relaxed)
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert!(!scratch.exists());
    fs::write(&scratch, b"existing").unwrap();
    assert!(
        NativeBackend
            .evaluate_ntfs_compression(&source, &scratch, 2 << 20, &|| false)
            .is_err()
    );
    assert_eq!(fs::read(&scratch).unwrap(), b"existing");
    assert_eq!(NativeBackend.stamp_path(&source).unwrap(), before);
    assert_eq!(
        security_descriptor(&fs::File::open(&source).unwrap()),
        security
    );
    assert_eq!(fs::read(&source).unwrap(), content);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_ntfs_storage_usage_matches_native_compressed_size() {
    use std::{
        io::Write,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    use veliqo::domain::filesystem::CompressionState;
    use windows_sys::Win32::{
        Foundation::{GetLastError, SetLastError},
        Storage::FileSystem::{COMPRESSION_FORMAT_DEFAULT, GetCompressedFileSizeW},
        System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_COMPRESSION},
    };

    let sandbox = Sandbox::new();
    if NativeBackend
        .volume_features(&sandbox.0)
        .unwrap()
        .compression
        != Support::Conditional
    {
        return;
    }
    let path = sandbox.0.join("native-compressed");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    file.write_all(&vec![b'a'; 1024 * 1024]).unwrap();
    file.sync_all().unwrap();
    let format = COMPRESSION_FORMAT_DEFAULT;
    let mut returned = 0;
    // Only the newly created file in the sandbox is compressed.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_COMPRESSION,
            (&format as *const u16).cast(),
            size_of::<u16>() as u32,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    file.sync_all().unwrap();
    drop(file);

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut high = 0;
    // The low word can equal u32::MAX on success, so clear the error first.
    let (low, error) = unsafe {
        SetLastError(0);
        let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
        (low, GetLastError())
    };
    assert!(low != u32::MAX || error == 0, "Windows error {error}");
    let native_size = (u64::from(high) << 32) | u64::from(low);
    let file = fs::File::open(&path).unwrap();
    assert_eq!(
        NativeBackend.compression_state(&file).unwrap(),
        CompressionState::Enabled
    );
    assert_eq!(
        NativeBackend.storage_usage(&file).unwrap().allocated_bytes,
        Some(native_size)
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_compression_denies_concurrent_writers() {
    if !windows_validation_requested() {
        return;
    }
    let sandbox = Sandbox::new();
    if NativeBackend
        .volume_features(&sandbox.0)
        .unwrap()
        .compression
        != Support::Conditional
    {
        return;
    }
    let source = sandbox.0.join("source");
    let scratch = sandbox.0.join("scratch");
    let content = vec![b'a'; 1024 * 1024];
    fs::write(&source, &content).unwrap();
    let calls = AtomicU64::new(0);
    let error = NativeBackend
        .evaluate_ntfs_compression(&source, &scratch, 2 << 20, &|| {
            if calls.fetch_add(1, Ordering::Relaxed) == 1 {
                assert!(fs::OpenOptions::new().write(true).open(&source).is_err());
                return true;
            }
            false
        })
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    assert!(!scratch.exists());
    assert_eq!(fs::read(&source).unwrap(), content);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_refs_staging_is_deleted_on_close() {
    if !windows_validation_requested() {
        return;
    }
    use std::io::Read;
    let sandbox = Sandbox::new();
    let caps = NativeBackend.capabilities(&sandbox.0).unwrap();
    if NativeBackend
        .volume_features(&sandbox.0)
        .unwrap()
        .block_clone
        != Support::Conditional
    {
        assert_ne!(caps.filesystem, "refs");
        return;
    }
    let source = sandbox.0.join("source");
    let scratch = sandbox.0.join("scratch");
    let content = data();
    fs::write(&source, &content).unwrap();
    let mut staged = NativeBackend.stage_block_clone(&source, &scratch).unwrap();
    let mut actual = Vec::new();
    staged.read_to_end(&mut actual).unwrap();
    assert_eq!(actual, content);
    drop(staged);
    assert!(!scratch.exists());
    let calls = AtomicU64::new(0);
    let error = NativeBackend
        .stage_block_clone_cancellable(&source, &scratch, &|| {
            calls.fetch_add(1, Ordering::Relaxed) == 1
        })
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    assert!(!scratch.exists());
    fs::write(&scratch, b"existing").unwrap();
    assert!(NativeBackend.stage_block_clone(&source, &scratch).is_err());
    assert_eq!(fs::read(&scratch).unwrap(), b"existing");
    assert_eq!(fs::read(&source).unwrap(), content);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_refs_staging_is_deleted_on_process_exit() {
    if !windows_validation_requested() {
        return;
    }
    const CHILD: &str = "VELIQO_TEST_STAGE_CHILD";
    if let Some(source) = std::env::var_os(CHILD) {
        let source = PathBuf::from(source);
        let scratch = source.with_file_name("scratch");
        let _staged = NativeBackend.stage_block_clone(&source, &scratch).unwrap();
        std::process::exit(91);
    }
    let sandbox = Sandbox::new();
    if NativeBackend
        .volume_features(&sandbox.0)
        .unwrap()
        .block_clone
        != Support::Conditional
    {
        return;
    }
    let source = sandbox.0.join("source");
    let content = data();
    fs::write(&source, &content).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "windows_refs_staging_is_deleted_on_process_exit"])
        .env(CHILD, &source)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(91));
    assert!(!sandbox.0.join("scratch").exists());
    assert_eq!(fs::read(&source).unwrap(), content);
}
