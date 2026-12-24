//! Native filesystem capability discovery and safe operations.
use std::{fs::Metadata, io, path::Path};
use veliqo_domain::filesystem::{
    Capabilities, CompressionState, DedupeRange, Deduplication, FileStamp, FilesystemBackend,
    StorageExtent, StorageUsage, VolumeFeatures,
};
#[cfg(any(windows, test))]
mod common;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Debug, Default, Clone, Copy)]
/// Host filesystem implementation of the portable backend contract.
pub struct NativeBackend;

impl NativeBackend {
    fn open_read_with_metadata(&self, path: &Path) -> io::Result<(std::fs::File, Metadata)> {
        #[cfg(unix)]
        let file = {
            use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)?
        };
        #[cfg(windows)]
        let file = {
            use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?
        };
        #[cfg(not(any(unix, windows)))]
        let file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || self.is_link(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok((file, metadata))
    }

    /// Identify the filesystem of an open descriptor for access observations.
    pub fn file_volume_id(&self, file: &std::fs::File) -> io::Result<String> {
        #[cfg(target_os = "macos")]
        {
            macos::file_volume_id(file)
        }
        #[cfg(target_os = "linux")]
        {
            linux::volume_id_file(file)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = file;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "descriptor volume identity unavailable",
            ))
        }
    }
}

/// Filesystem-reported allocation for a bounded, data-only compression trial.
/// These values do not establish exclusive allocation or reclaimed space.
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressionEvaluation {
    /// Total logical bytes evaluated by the trial.
    pub logical_bytes: u64,
    /// Allocated bytes before compression, when the filesystem reports them.
    pub uncompressed_allocated_bytes: Option<u64>,
    /// Allocated bytes after compression, when the filesystem reports them.
    pub compressed_allocated_bytes: Option<u64>,
    /// Logical bytes mapped to encoded extents, when the filesystem exposes them.
    pub encoded_logical_bytes: Option<u64>,
    /// Data extent lengths including sharing, when available from the filesystem.
    pub uncompressed_backing_extent_bytes: Option<u64>,
    /// Compressed backing extent bytes, when available from the filesystem.
    pub compressed_backing_extent_bytes: Option<u64>,
}

#[cfg(target_os = "linux")]
impl NativeBackend {
    /// Evaluate Btrfs compression using unnamed scratch files on the same
    /// filesystem. Source extents are never rewritten. The trial is limited
    /// to the smaller of `max_bytes` and 256 MiB.
    pub fn evaluate_btrfs_compression(
        &self,
        source: &Path,
        scratch_directory: &Path,
        max_bytes: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<CompressionEvaluation> {
        linux::evaluate_btrfs_compression(self, source, scratch_directory, max_bytes, cancelled)
    }
}

#[cfg(target_os = "windows")]
impl NativeBackend {
    /// Evaluate compression on an exclusive, delete-on-close scratch file.
    /// The source and its metadata are never modified. The trial is limited to
    /// the smaller of `max_bytes` and 256 MiB.
    pub fn evaluate_ntfs_compression(
        &self,
        source: &Path,
        scratch: &Path,
        max_bytes: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<CompressionEvaluation> {
        windows::evaluate_ntfs_compression(source, scratch, max_bytes, cancelled)
    }

    /// Stage data in a new delete-on-close file using native ReFS block cloning.
    /// The returned handle owns the scratch file. It is never a replacement.
    pub fn stage_block_clone(&self, source: &Path, scratch: &Path) -> io::Result<std::fs::File> {
        self.stage_block_clone_cancellable(source, scratch, &|| false)
    }

    /// Cancel between native clone requests and verification reads. Any
    /// unfinished staging file is deleted when its handle closes.
    pub fn stage_block_clone_cancellable(
        &self,
        source: &Path,
        scratch: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<std::fs::File> {
        windows::stage_block_clone(source, scratch, cancelled)
    }
}

impl FilesystemBackend for NativeBackend {
    #[cfg(target_os = "macos")]
    fn volume_id(&self, path: &Path) -> io::Result<String> {
        macos::volume_id(path)
    }
    #[cfg(target_os = "linux")]
    fn volume_id(&self, path: &Path) -> io::Result<String> {
        linux::volume_id(path)
    }
    #[cfg(target_os = "windows")]
    fn volume_id(&self, path: &Path) -> io::Result<String> {
        windows::volume_id(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<std::fs::File> {
        self.open_read_with_metadata(path).map(|(file, _)| file)
    }
    fn open_read_stamped(&self, path: &Path) -> io::Result<(std::fs::File, FileStamp)> {
        let (file, metadata) = self.open_read_with_metadata(path)?;
        #[cfg(windows)]
        let stamp = {
            let _ = metadata;
            self.stamp_file(&file)?
        };
        #[cfg(not(windows))]
        let stamp = self.stamp(&metadata);
        Ok((file, stamp))
    }

    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        #[cfg(target_os = "linux")]
        {
            linux::capabilities(path)
        }
        #[cfg(target_os = "windows")]
        {
            windows::capabilities(path)
        }
        #[cfg(target_os = "macos")]
        {
            if veliqo_apfs::sys::require_apfs(path).is_ok() {
                use veliqo_domain::filesystem::Support;
                Ok(Capabilities {
                    filesystem: "apfs".into(),
                    deduplication: Support::Native,
                    compression: Support::Native,
                })
            } else {
                Ok(Capabilities::read_only("non-apfs"))
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            let _ = path;
            Ok(Capabilities::read_only("unknown"))
        }
    }
    fn volume_features(&self, path: &Path) -> io::Result<VolumeFeatures> {
        #[cfg(target_os = "windows")]
        {
            windows::volume_features(path)
        }
        #[cfg(target_os = "linux")]
        {
            linux::volume_features(path)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = path;
            Ok(VolumeFeatures::default())
        }
    }
    fn compression_state(&self, file: &std::fs::File) -> io::Result<CompressionState> {
        #[cfg(target_os = "windows")]
        {
            windows::compression_state(file)
        }
        #[cfg(target_os = "linux")]
        {
            linux::compression_state(file)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = file;
            Ok(CompressionState::Unsupported)
        }
    }
    fn stamp_file(&self, file: &std::fs::File) -> io::Result<FileStamp> {
        #[cfg(target_os = "windows")]
        {
            windows::stamp_file(file)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(self.stamp(&file.metadata()?))
        }
    }
    fn stamp_path(&self, path: &Path) -> io::Result<FileStamp> {
        #[cfg(target_os = "windows")]
        {
            windows::stamp_path(path)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(self.stamp(&std::fs::symlink_metadata(path)?))
        }
    }
    fn stamp_path_with_metadata(&self, path: &Path, metadata: &Metadata) -> io::Result<FileStamp> {
        #[cfg(target_os = "windows")]
        {
            let _ = metadata;
            self.stamp_path(path)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = path;
            Ok(self.stamp(metadata))
        }
    }
    fn storage_usage(&self, file: &std::fs::File) -> io::Result<StorageUsage> {
        #[cfg(target_os = "linux")]
        {
            linux::storage_usage(file)
        }
        #[cfg(target_os = "windows")]
        {
            windows::storage_usage(file)
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(StorageUsage {
                allocated_bytes: file.metadata()?.blocks().checked_mul(512),
                shared_logical_bytes: None,
                backing_extent_bytes: None,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            let _ = file;
            Ok(StorageUsage::default())
        }
    }
    fn storage_extents(&self, file: &std::fs::File) -> io::Result<Option<Vec<StorageExtent>>> {
        #[cfg(target_os = "linux")]
        {
            linux::storage_extents(file)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = file;
            Ok(None)
        }
    }
    fn is_link(&self, metadata: &Metadata) -> bool {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        }
        #[cfg(not(target_os = "windows"))]
        {
            metadata.file_type().is_symlink()
        }
    }
    fn stamp(&self, metadata: &Metadata) -> FileStamp {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            use veliqo_domain::filesystem::FileId;
            FileStamp {
                id: Some(FileId {
                    volume: metadata.dev(),
                    file: metadata.ino() as u128,
                }),
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: Some((metadata.ctime(), metadata.ctime_nsec())),
            }
        }
        #[cfg(not(unix))]
        {
            FileStamp {
                id: None,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: None,
            }
        }
    }
    fn supports_direct_deduplication(&self) -> bool {
        cfg!(all(
            target_os = "linux",
            feature = "native-fs-validation",
            debug_assertions
        ))
    }
    fn dedupe_range_alignment(&self, path: &Path) -> io::Result<Option<u64>> {
        #[cfg(target_os = "linux")]
        {
            linux::range_alignment(self, path)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            Ok(None)
        }
    }
    fn deduplicate_ranges(
        &self,
        source: (&Path, &FileStamp),
        target: (&Path, &FileStamp),
        ranges: &[DedupeRange],
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Deduplication> {
        #[cfg(target_os = "linux")]
        {
            linux::deduplicate_ranges(self, source, target, ranges, cancelled)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (source, target, ranges, cancelled);
            Ok(Deduplication::Unsupported)
        }
    }
    fn deduplicate(
        &self,
        source: (&Path, &FileStamp),
        target: (&Path, &FileStamp),
    ) -> io::Result<Deduplication> {
        #[cfg(target_os = "linux")]
        {
            linux::deduplicate(self, source, target)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (source, target);
            Ok(Deduplication::Unsupported)
        }
    }
}
