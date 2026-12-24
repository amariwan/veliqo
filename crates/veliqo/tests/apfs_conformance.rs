//! Mandatory native APFS semantics. Missing APFS capabilities fail the test.
//!
//! Compression coverage uses controlled low-level policy rates so host
//! AccessBudget / CostRejected outcomes under the production optimizer policy
//! cannot skip the native mutation checks. Capability probes stay mandatory.

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::{CStr, CString},
        fs,
        io::Write,
        os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, PermissionsExt},
        },
        path::{Path, PathBuf},
        sync::atomic::AtomicU64,
        time::{SystemTime, UNIX_EPOCH},
    };
    use veliqo::{
        CancellationToken, OptimizeConfig, Optimizer,
        apfs::{
            compress::{self, Outcome, Settings},
            replace::{DirFd, Replaced, TouchedDirs},
            scan::{Dir, File},
            sys,
        },
        domain::filesystem::{FilesystemBackend, Support},
        policy::efficiency::Rates,
        system::NativeBackend,
    };

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let root = std::env::var_os("VELIQO_TEST_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is before UNIX epoch")
                .as_nanos();
            let path = root.join(format!(
                "veliqo-apfs-conformance-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create isolated APFS test directory");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("restrict APFS test directory permissions");
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("could not remove APFS conformance directory: {error}");
            }
        }
    }

    fn set_xattr(path: &Path, name: &CStr, value: &[u8]) -> std::io::Result<()> {
        use std::os::unix::ffi::OsStrExt;

        let path = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `path` and `name` are NUL-terminated CStrings that live for
        // the whole call. `value` is a valid readable slice of `value.len()`
        // bytes. Both pointers are passed only to setxattr and are not retained.
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    fn get_xattr(path: &Path, name: &CStr) -> std::io::Result<Vec<u8>> {
        use std::os::unix::ffi::OsStrExt;

        let path = CString::new(path.as_os_str().as_bytes())?;
        let mut value = vec![0_u8; 256];
        // SAFETY: `path` and `name` are NUL-terminated CStrings that live for
        // the whole call. `value` is a writable buffer of `value.len()` bytes.
        // getxattr writes at most that many bytes; a negative size is handled
        // as an error before truncation.
        let size = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if size < 0 {
            return Err(std::io::Error::last_os_error());
        }
        value.truncate(size as usize);
        Ok(value)
    }

    fn assert_preserved_metadata(path: &Path, xattr_name: &CStr, xattr_value: &[u8]) {
        assert_eq!(get_xattr(path, xattr_name).unwrap(), xattr_value);
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    fn scanned(path: &Path) -> File {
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

    fn scanned_dir(path: &Path) -> Vec<Dir> {
        let dir = fs::canonicalize(path.parent().unwrap()).unwrap();
        let m = fs::metadata(&dir).unwrap();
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

    /// Compress with deterministic policy rates. This path checks native
    /// mutation semantics, not the host-dependent optimizer cost policy.
    fn compress_with_controlled_policy(path: &Path) {
        let settings = Settings {
            algorithm: compress::Algorithm::Lzfse,
            dry_run: false,
            min_saving: 0.0,
            durable: false,
            max_read_overhead_percent: Some(1_000_000_000.0),
        };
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
        let dirs = scanned_dir(path);
        let touched = TouchedDirs::new();
        let dir = DirFd::open(&dirs, 0, &touched).unwrap();
        let file = scanned(path);
        match compress::prepare_with_policy(&dir, &file, &settings, rates, &AtomicU64::new(0))
            .unwrap()
        {
            Outcome::Compressed {
                prepared: Some(prepared),
                ..
            } => {
                let (replaced, _) = prepared.commit(&file, false).unwrap();
                assert!(matches!(replaced, Replaced::Clean));
            }
            Outcome::Compressed { prepared: None, .. } => {}
            Outcome::NotWorthIt => panic!("controlled-policy compression was not worth it"),
            Outcome::AccessBudgetExceeded {
                random_percent,
                sequential_percent,
            } => panic!(
                "controlled-policy compression hit access budget: random={random_percent} sequential={sequential_percent}"
            ),
            Outcome::CostRejected => {
                panic!("controlled-policy compression was cost-rejected")
            }
            Outcome::AccessUnmeasured => {
                panic!("controlled-policy compression left access unmeasured")
            }
        }
    }

    #[test]
    fn native_apfs_conformance_is_fail_closed() {
        // Isolate cache and journal state from the user home without mutating
        // process-wide environment for sibling tests.
        if std::env::var_os("VELIQO_APFS_CONFORMANCE_CHILD").is_none() {
            let home = {
                let root = std::env::var_os("VELIQO_TEST_ROOT")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                let nonce = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("system clock is before UNIX epoch")
                    .as_nanos();
                let path = root.join(format!(
                    "veliqo-apfs-conformance-home-{}-{nonce}",
                    std::process::id()
                ));
                fs::create_dir(&path).expect("create isolated conformance home");
                path
            };
            let cache = home.join("cache");
            fs::create_dir(&cache).expect("create isolated conformance cache");
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "macos::native_apfs_conformance_is_fail_closed"])
                .env("VELIQO_APFS_CONFORMANCE_CHILD", "1")
                .env("HOME", &home)
                .env("VELIQO_CACHE_DIR", &cache)
                .status();
            let _ = fs::remove_dir_all(home);
            assert!(status.unwrap().success());
            return;
        }

        let sandbox = TestDirectory::new();
        let capabilities = NativeBackend.capabilities(&sandbox.0).unwrap();
        assert_eq!(capabilities.filesystem, "apfs");
        assert_eq!(capabilities.compression, Support::Native);
        assert_eq!(
            fs::metadata(&sandbox.0).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let path = sandbox.0.join("document.txt");
        let edited_path = sandbox.0.join("edited-document.txt");
        let xattr_name = CString::new("com.veliqo.conformance").unwrap();
        let xattr_value = b"preserve-through-native-mutations";
        // A single repeated non-zero byte gives the automatic codec a large,
        // deterministic saving margin even on runners reporting resource pressure.
        let original = vec![b'V'; 2 * 1024 * 1024];
        fs::write(&path, &original).unwrap();
        fs::write(&edited_path, &original).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(&edited_path, fs::Permissions::from_mode(0o640)).unwrap();
        set_xattr(&path, &xattr_name, xattr_value).unwrap();
        set_xattr(&edited_path, &xattr_name, xattr_value).unwrap();

        for target in [&path, &edited_path] {
            compress_with_controlled_policy(target);
        }
        for compressed_path in [&path, &edited_path] {
            assert_ne!(
                std::os::macos::fs::MetadataExt::st_flags(&fs::metadata(compressed_path).unwrap())
                    & libc::UF_COMPRESSED,
                0
            );
            assert_eq!(fs::read(compressed_path).unwrap(), original);
        }
        assert_preserved_metadata(&path, &xattr_name, xattr_value);
        assert_preserved_metadata(&edited_path, &xattr_name, xattr_value);

        let file = fs::File::open(&path).unwrap();
        // SAFETY: `file` stays open for the mapping lifetime. The mapped file
        // is not mutated while mapped; the mapping is dropped before later
        // optimizer deoptimization mutates the path.
        let mapping = unsafe { memmap2::MmapOptions::new().map(&file).unwrap() };
        assert_eq!(&mapping[..], &original);
        drop(mapping);

        let appended = b"Native append remains byte preserving.\n";
        fs::OpenOptions::new()
            .append(true)
            .open(&edited_path)
            .unwrap()
            .write_all(appended)
            .unwrap();
        let mut edited_expected = original.clone();
        edited_expected.extend_from_slice(appended);
        assert_eq!(fs::read(&edited_path).unwrap(), edited_expected);

        let report = Optimizer::new()
            .optimize(
                &OptimizeConfig {
                    paths: vec![sandbox.0.clone()],
                    compress: false,
                    deoptimize: true,
                    use_cache: false,
                    ..Default::default()
                },
                &CancellationToken::new(),
            )
            .unwrap();
        assert!(
            report.actions.deoptimized_files >= 1,
            "{:?}",
            report.skipped
        );
        for materialized_path in [&path, &edited_path] {
            assert_eq!(
                std::os::macos::fs::MetadataExt::st_flags(
                    &fs::metadata(materialized_path).unwrap()
                ) & libc::UF_COMPRESSED,
                0
            );
            assert_preserved_metadata(materialized_path, &xattr_name, xattr_value);
        }
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(&edited_path).unwrap(), edited_expected);
    }
}
