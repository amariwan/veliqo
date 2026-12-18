//! Platform-independent filesystem contracts.
use std::{fs::File, io, path::Path, time::SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// Runtime capability level for a filesystem operation.
pub enum Support {
    /// The operation is not supported.
    Unsupported,
    /// The filesystem is a candidate. The kernel must still accept each operation.
    Conditional,
    /// The backend reports native support.
    Native,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// Operations supported or conditionally supported by a filesystem.
pub struct Capabilities {
    /// Filesystem type reported by the backend.
    pub filesystem: String,
    /// Capability for native deduplication.
    pub deduplication: Support,
    /// Capability or policy for native compression.
    pub compression: Support,
}

impl Capabilities {
    /// Describe a filesystem with mutation capabilities disabled.
    pub fn read_only(filesystem: impl Into<String>) -> Self {
        Self {
            filesystem: filesystem.into(),
            deduplication: Support::Unsupported,
            compression: Support::Unsupported,
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
/// File identifier scoped to a volume.
pub struct FileId {
    /// Identifier of the volume containing the file.
    pub volume: u64,
    /// File identifier within the volume.
    pub file: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Observed identity, length and timestamps used to detect changes.
pub struct FileStamp {
    /// File identity, when the platform supplied one.
    pub id: Option<FileId>,
    /// Length in bytes.
    pub length: u64,
    /// Last observed modification time, when available.
    pub modified: Option<SystemTime>,
    /// Observed change time components, when available.
    pub change: Option<(i64, i64)>,
}

/// Native facilities reported by the volume, independently of mutation policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeFeatures {
    /// Capability for native block sharing.
    pub block_clone: Support,
    /// Capability or policy for native compression.
    pub compression: Support,
    /// Whether persistent access control lists are reported.
    pub persistent_acls: Option<bool>,
    /// Whether named streams are reported.
    pub named_streams: Option<bool>,
    /// Whether sparse files are reported.
    pub sparse_files: Option<bool>,
    /// Whether reparse points are reported.
    pub reparse_points: Option<bool>,
}

impl Default for VolumeFeatures {
    fn default() -> Self {
        Self {
            block_clone: Support::Unsupported,
            compression: Support::Unsupported,
            persistent_acls: None,
            named_streams: None,
            sparse_files: None,
            reparse_points: None,
        }
    }
}

/// Compression setting or policy hint. Inherited settings may depend on mounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionState {
    /// The operation is not supported.
    Unsupported,
    /// The state could not be determined.
    Unknown,
    /// Native compression is enabled for the file.
    Enabled,
    /// Native compression is disabled for the file.
    Disabled,
    /// The compression state is inherited from the filesystem.
    Inherited,
}

/// Per-file observations. Allocation includes shared blocks and is not exclusive
/// physical usage. Shared ranges can also be retained by snapshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageUsage {
    /// Allocated bytes reported by the filesystem; shared blocks may be counted more than once.
    pub allocated_bytes: Option<u64>,
    /// Logical bytes in shared extents, when observable.
    pub shared_logical_bytes: Option<u64>,
    /// Filesystem data extent allocation backing this file, including shared
    /// extents. Excludes metadata and device replication. Unknown when the
    /// filesystem cannot expose backing lengths safely.
    pub backing_extent_bytes: Option<u64>,
}

/// A mapped logical extent. Holes and unwritten extents are omitted. An
/// unavailable layout must never be treated as evidence of reclaimable space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageExtent {
    /// Starting byte offset in the file.
    pub offset: u64,
    /// Length in bytes.
    pub length: u64,
    /// Whether the extent is reported as shared.
    pub shared: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Result of a native compare and share request.
pub enum Deduplication {
    /// Native sharing completed.
    Shared {
        /// Number of bytes shared by the native operation.
        bytes: u64,
    },
    /// Some requests succeeded before the operation stopped.
    Partial {
        /// Number of bytes shared before the operation stopped.
        bytes: u64,
        /// Reason execution stopped or was skipped.
        reason: ShareStop,
    },
    /// The compared content differs.
    Different,
    /// The operation is not supported.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Reason a range sharing request stopped.
pub enum ShareStop {
    /// The compared content differs.
    Different,
    /// The operation is not supported.
    Unsupported,
    /// The file no longer matches the observed state.
    Changed,
    /// Work stopped after cancellation.
    Cancelled,
    /// The filesystem reported less progress than requested.
    ShortResult,
    /// The native operation stopped with this I/O error kind.
    Io(std::io::ErrorKind),
}

/// A candidate range. Only a native compare-and-share operation may share it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DedupeRange {
    /// Starting byte offset in the source file.
    pub source_offset: u64,
    /// Starting byte offset in the target file.
    pub target_offset: u64,
    /// Length in bytes.
    pub length: u64,
}

/// Implementations must preserve contents and metadata. Mutation must revalidate
/// identities and use a native primitive that cannot replace differing data.
pub trait FilesystemBackend: Send + Sync {
    /// Report the backend capabilities for a path.
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities>;
    /// Identify the filesystem whose free space is reported. Subvolumes on a
    /// shared filesystem must use the same key where the OS exposes one.
    fn volume_id(&self, path: &Path) -> io::Result<String> {
        self.stamp_path(path)?
            .id
            .map(|id| format!("volume:{:016x}", id.volume))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "volume identity unavailable")
            })
    }
    /// Inspect the native features of the path’s volume.
    fn volume_features(&self, _path: &Path) -> io::Result<VolumeFeatures> {
        Ok(VolumeFeatures::default())
    }
    /// Inspect the compression state of an open file.
    fn compression_state(&self, _file: &File) -> io::Result<CompressionState> {
        Ok(CompressionState::Unsupported)
    }
    /// Open a file for read-only inspection. Native backends should refuse
    /// final-component links and avoid blocking on special files.
    fn open_read(&self, path: &Path) -> io::Result<std::fs::File> {
        std::fs::File::open(path)
    }
    /// Open for reading and obtain the identity of that same descriptor.
    /// Backends may reuse metadata collected while validating the open.
    fn open_read_stamped(&self, path: &Path) -> io::Result<(File, FileStamp)> {
        let file = self.open_read(path)?;
        let metadata = file.metadata()?;
        if self.is_link(&metadata) || !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let stamp = self.stamp_file(&file)?;
        Ok((file, stamp))
    }
    /// Check whether a path is a link.
    fn is_link(&self, metadata: &std::fs::Metadata) -> bool {
        metadata.file_type().is_symlink()
    }
    /// Read the identity and timestamps from an open file.
    fn stamp(&self, metadata: &std::fs::Metadata) -> FileStamp;
    /// Platforms with handle-only file IDs override these two methods.
    fn stamp_file(&self, file: &File) -> io::Result<FileStamp> {
        Ok(self.stamp(&file.metadata()?))
    }
    /// Read the identity and timestamps for a path.
    fn stamp_path(&self, path: &Path) -> io::Result<FileStamp> {
        Ok(self.stamp(&std::fs::symlink_metadata(path)?))
    }
    /// Read a path stamp using metadata already obtained without following links.
    /// Backends with handle-only IDs must retain their normal path lookup.
    fn stamp_path_with_metadata(
        &self,
        path: &Path,
        _metadata: &std::fs::Metadata,
    ) -> io::Result<FileStamp> {
        self.stamp_path(path)
    }
    /// Observe allocation without changing the file. Unknown values stay unknown.
    fn storage_usage(&self, _file: &File) -> io::Result<StorageUsage> {
        Ok(StorageUsage::default())
    }
    /// Bounded, read-only extent map, or `None` when physical mapping is uncertain.
    fn storage_extents(&self, _file: &File) -> io::Result<Option<Vec<StorageExtent>>> {
        Ok(None)
    }
    /// Whether this backend implements the portable deduplication operation.
    fn supports_direct_deduplication(&self) -> bool {
        false
    }
    /// Required alignment for native range sharing, or `None` if unsupported.
    fn dedupe_range_alignment(&self, _path: &Path) -> io::Result<Option<u64>> {
        Ok(None)
    }
    /// Compare and share aligned ranges without replacing differing data.
    fn deduplicate_ranges(
        &self,
        _source: (&Path, &FileStamp),
        _target: (&Path, &FileStamp),
        _ranges: &[DedupeRange],
        _cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Deduplication> {
        Ok(Deduplication::Unsupported)
    }
    /// Deduplicate for Default.
    fn deduplicate(
        &self,
        _source: (&Path, &FileStamp),
        _target: (&Path, &FileStamp),
    ) -> io::Result<Deduplication> {
        Ok(Deduplication::Unsupported)
    }
}
