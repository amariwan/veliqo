//! Mandatory native APFS semantics. Missing APFS capabilities fail the test.

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::{CStr, CString},
        fs,
        io::Write,
        os::{macos::fs::MetadataExt, unix::fs::PermissionsExt},
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };
    use veliqo::{
        CancellationToken, OptimizeConfig, Optimizer,
        domain::filesystem::{FilesystemBackend, Support},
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

    #[test]
    fn native_apfs_conformance_is_fail_closed() {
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

        let mut config = OptimizeConfig {
            paths: vec![sandbox.0.clone()],
            dedupe: false,
            compress: true,
            min_size: 1,
            use_cache: false,
            ..Default::default()
        };
        config.efficiency.defer_on_low_power_or_thermal = false;
        let report = Optimizer::new()
            .optimize(&config, &CancellationToken::new())
            .unwrap();
        let forecast = if report.actions.compressed_files != 2 {
            veliqo::apfs::compress::predict_allocation(
                &fs::File::open(&path).unwrap(),
                config.min_saving_percent,
            )
            .unwrap()
        } else {
            None
        };
        assert_eq!(
            report.actions.compressed_files, 2,
            "native APFS compression was not performed: actions={:?} skipped={:?} default_rate_forecast={forecast:?}",
            report.actions, report.skipped,
        );
        for compressed_path in [&path, &edited_path] {
            assert_ne!(
                fs::metadata(compressed_path).unwrap().st_flags() & libc::UF_COMPRESSED,
                0
            );
            assert_eq!(fs::read(compressed_path).unwrap(), original);
        }
        assert_preserved_metadata(&path, &xattr_name, xattr_value);
        assert_preserved_metadata(&edited_path, &xattr_name, xattr_value);

        let file = fs::File::open(&path).unwrap();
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
                fs::metadata(materialized_path).unwrap().st_flags() & libc::UF_COMPRESSED,
                0
            );
            assert_preserved_metadata(materialized_path, &xattr_name, xattr_value);
        }
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(&edited_path).unwrap(), edited_expected);
    }
}
