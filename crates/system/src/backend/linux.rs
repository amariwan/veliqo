//! Native Linux compare-and-share through FIDEDUPERANGE.
use std::os::{
    fd::AsRawFd,
    unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};
use veliqo_domain::filesystem::{
    Capabilities, CompressionState, DedupeRange, Deduplication, FileStamp, FilesystemBackend,
    ShareStop, StorageExtent, StorageUsage, Support, VolumeFeatures,
};

mod btrfs;
mod safety;
mod secure_path;

pub fn capabilities(path: &Path) -> io::Result<Capabilities> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // statfs fills the structure on success.
    if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut caps = capabilities_for_type(stat.f_type as u32);
    if !validation_scope(path, false) {
        caps.deduplication = Support::Unsupported;
    }
    Ok(caps)
}

// Native Linux mutations are not released until the native matrix is verified.
// Debug validation builds may operate only inside their own named fixtures on
// an explicitly designated test volume. Release builds cannot enable this path.
fn validation_scope(path: &Path, fixture_required: bool) -> bool {
    if !cfg!(all(feature = "native-fs-validation", debug_assertions)) {
        return false;
    }
    let Some(root) = std::env::var_os("VELIQO_NATIVE_VALIDATION_ROOT") else {
        return false;
    };
    validation_path(Path::new(&root), path, fixture_required)
}

fn validation_path(root: &Path, path: &Path, fixture_required: bool) -> bool {
    let (Ok(root), Ok(path)) = (std::fs::canonicalize(root), std::fs::canonicalize(path)) else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(&root) else {
        return false;
    };
    let Some(first) = relative.components().next() else {
        return !fixture_required;
    };
    let name = first.as_os_str().to_string_lossy();
    if !name.starts_with("veliqo-native-") && !name.starts_with("veliqo-integration-") {
        return false;
    }
    std::fs::symlink_metadata(root.join(first.as_os_str())).is_ok_and(|metadata| {
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0
    })
}

/// Btrfs assigns distinct device IDs to subvolumes on the same filesystem.
/// Use its filesystem UUID to avoid counting the same free space repeatedly.
pub fn volume_id(path: &Path) -> io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    volume_id_file(&file)
}

pub(super) fn volume_id_file(file: &File) -> io::Result<String> {
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    // fstatfs writes the structure on success.
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if fs.f_type as u32 == 0x9123_683e {
        #[repr(C)]
        struct FsInfo {
            max_id: u64,
            num_devices: u64,
            fsid: [u8; 16],
            rest: [u8; 992],
        }
        let mut info = FsInfo {
            max_id: 0,
            num_devices: 0,
            fsid: [0; 16],
            rest: [0; 992],
        };
        const BTRFS_IOC_FS_INFO: libc::Ioctl = libc::_IOR::<FsInfo>(0x94, 31);
        // The ioctl writes the fixed-size btrfs_ioctl_fs_info_args structure.
        if unsafe { libc::ioctl(file.as_raw_fd(), BTRFS_IOC_FS_INFO, &mut info) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if info.fsid == [0; 16] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "empty Btrfs filesystem ID",
            ));
        }
        return Ok(format!("btrfs:{:032x}", u128::from_be_bytes(info.fsid)));
    }
    Ok(format!("volume:{:016x}", file.metadata()?.dev()))
}

fn filesystem_type(file: &File) -> io::Result<u32> {
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat.f_type as u32)
}

fn temporary_file(directory: &File) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    // O_TMPFILE creates an unnamed inode. The kernel removes it on close,
    // including process termination, without path-based cleanup.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // openat returned a new descriptor owned by this function.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn set_btrfs_compression(file: &File, compress: bool) -> io::Result<()> {
    const COMPRESSED: libc::c_int = 0x4;
    const NO_COMPRESS: libc::c_int = 0x400;
    let get_flags = libc::_IOR::<libc::c_long>(b'f' as u32, 1);
    let set_flags = libc::_IOW::<libc::c_long>(b'f' as u32, 2);
    let mut flags: libc::c_int = 0;
    // These ioctls operate only on our new unnamed scratch inodes.
    if unsafe { libc::ioctl(file.as_raw_fd(), get_flags, &mut flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    flags &= !(COMPRESSED | NO_COMPRESS);
    flags |= if compress { COMPRESSED } else { NO_COMPRESS };
    if unsafe { libc::ioctl(file.as_raw_fd(), set_flags, &flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Compare native Btrfs compression with an uncompressed scratch copy.
/// Existing source extents are never rewritten, including shared extents.
pub fn evaluate_btrfs_compression(
    backend: &impl FilesystemBackend,
    source_path: &Path,
    scratch_directory: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<crate::backend::CompressionEvaluation> {
    if !validation_scope(source_path, true) || !validation_scope(scratch_directory, true) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native Linux validation requires an isolated test fixture",
        ));
    }
    const HARD_LIMIT: u64 = 256 << 20;
    let check_cancelled = || {
        if cancelled() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
        } else {
            Ok(())
        }
    };
    let mut source = backend.open_read(source_path)?;
    if capabilities_for_type(filesystem_type(&source)?).filesystem != "btrfs" {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Btrfs source required",
        ));
    }
    let original = backend.stamp_file(&source)?;
    if original.length == 0 || original.length > max_bytes.min(HARD_LIMIT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source exceeds evaluation limits or is empty",
        ));
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(scratch_directory)?;
    if volume_id_file(&source)? != volume_id_file(&directory)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "different filesystems",
        ));
    }
    check_cancelled()?;
    let mut plain = temporary_file(&directory)?;
    let mut compressed = temporary_file(&directory)?;
    set_btrfs_compression(&plain, false)?;
    set_btrfs_compression(&compressed, true)?;
    let mut input = [0u8; 65536];
    let mut remaining = original.length;
    while remaining > 0 {
        check_cancelled()?;
        let count = remaining.min(input.len() as u64) as usize;
        source.read_exact(&mut input[..count])?;
        plain.write_all(&input[..count])?;
        compressed.write_all(&input[..count])?;
        remaining -= count as u64;
    }
    plain.sync_all()?;
    compressed.sync_all()?;
    source.seek(SeekFrom::Start(0))?;
    plain.seek(SeekFrom::Start(0))?;
    compressed.seek(SeekFrom::Start(0))?;
    let (mut a, mut b) = ([0u8; 65536], [0u8; 65536]);
    remaining = original.length;
    while remaining > 0 {
        check_cancelled()?;
        let count = remaining.min(input.len() as u64) as usize;
        source.read_exact(&mut input[..count])?;
        plain.read_exact(&mut a[..count])?;
        compressed.read_exact(&mut b[..count])?;
        if input[..count] != a[..count] || input[..count] != b[..count] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source or scratch data changed",
            ));
        }
        remaining -= count as u64;
    }
    if backend.stamp_file(&source)? != original || backend.stamp_path(source_path)? != original {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "source changed"));
    }
    let encoded_logical_bytes = mapped_extents(&compressed)?.map(|map| map.encoded_logical_bytes);
    let plain_usage = storage_usage(&plain)?;
    let compressed_usage = storage_usage(&compressed)?;
    Ok(crate::backend::CompressionEvaluation {
        logical_bytes: original.length,
        uncompressed_allocated_bytes: plain_usage.allocated_bytes,
        compressed_allocated_bytes: compressed_usage.allocated_bytes,
        encoded_logical_bytes,
        uncompressed_backing_extent_bytes: plain_usage.backing_extent_bytes,
        compressed_backing_extent_bytes: compressed_usage.backing_extent_bytes,
    })
}

/// Btrfs compression is a filesystem policy. Defragmentation can unshare
/// extents, so Veliqo does not enable compression mutation.
pub fn volume_features(path: &Path) -> io::Result<VolumeFeatures> {
    let caps = capabilities(path)?;
    Ok(VolumeFeatures {
        block_clone: caps.deduplication,
        compression: if caps.filesystem == "btrfs" && caps.deduplication == Support::Conditional {
            Support::Conditional
        } else {
            Support::Unsupported
        },
        ..VolumeFeatures::default()
    })
}

pub fn compression_state(file: &File) -> io::Result<CompressionState> {
    if file_alignment(file)?.is_none() {
        return Ok(CompressionState::Unsupported);
    }
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    // fstatfs writes a valid statfs on success.
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if fs.f_type as u32 != 0x9123_683e {
        return Ok(CompressionState::Unsupported);
    }
    // FS_IOC_GETFLAGS returns the per-inode policy flags, not actual
    // compression of every extent or the mount's compression policy.
    let mut flags: libc::c_int = 0;
    let request = libc::_IOR::<libc::c_long>(b'f' as u32, 1);
    if unsafe { libc::ioctl(file.as_raw_fd(), request, &mut flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if flags & 0x400 != 0 {
        CompressionState::Disabled
    } else if flags & 0x4 != 0 {
        CompressionState::Enabled
    } else {
        CompressionState::Inherited
    })
}

/// Maps a Linux `statfs` filesystem magic to conservative capabilities.
///
/// Btrfs and XFS support kernel compare-and-share (`FIDEDUPERANGE`). OpenZFS
/// manages compression and deduplication itself; Veliqo does not mutate files
/// on ZFS.
pub fn capabilities_for_type(kind: u32) -> Capabilities {
    let (filesystem, deduplication) = match kind {
        0x9123_683e => ("btrfs", Support::Conditional),
        0x5846_5342 => ("xfs", Support::Conditional),
        0xEF53 => ("ext4", Support::Unsupported),
        0x0102_1994 => ("tmpfs", Support::Unsupported),
        0xF2F5_2010 => ("f2fs", Support::Unsupported),
        0xca45_1a4e => ("bcachefs", Support::Unsupported),
        0x6573_5546 => ("fuse", Support::Unsupported),
        0x6969 => ("nfs", Support::Unsupported),
        0x794c_7630 => ("overlayfs", Support::Unsupported),
        0x2fc1_2fc1 => ("zfs", Support::Unsupported),
        _ => {
            return Capabilities::read_only(format!("linux-0x{kind:x}"));
        }
    };
    Capabilities {
        filesystem: filesystem.into(),
        deduplication,
        compression: Support::Unsupported,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    src_offset: u64,
    src_length: u64,
    count: u16,
    reserved1: u16,
    reserved2: u32,
    dest_fd: i64,
    dest_offset: u64,
    bytes_deduped: u64,
    status: i32,
    reserved3: u32,
}

fn open_checked(
    path: &Path,
    write: bool,
    stamp: &FileStamp,
    backend: &impl FilesystemBackend,
) -> io::Result<File> {
    let file = secure_path::open_no_symlinks(path, write)?;
    let meta = file.metadata()?;
    // Only the effective user's single-link regular files are eligible.
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || backend.stamp(&meta) != *stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed or is protected",
        ));
    }
    Ok(file)
}

/// `FIDEDUPERANGE`: compare the ranges and share the blocks that are equal.
const FIDEDUPERANGE: libc::Ioctl = libc::_IOWR::<[u8; 24]>(0x94, 54);
/// Largest range per request, keeping the kernel's work bounded.
const MAX_DEDUPE_RANGE: u64 = 16 << 20;

/// Query the opened filesystem rather than trusting a path's mount identity.
fn file_alignment(file: &File) -> io::Result<Option<u64>> {
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    // Both calls initialize their output structure on success.
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if capabilities_for_type(fs.f_type as u32).deduplication != Support::Conditional {
        return Ok(None);
    }
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatvfs(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let alignment = u64::try_from(u128::from(stat.f_frsize))
        .map_err(|_| io::Error::other("filesystem alignment exceeds u64"))?;
    Ok(
        (alignment > 0 && alignment.is_power_of_two() && alignment <= MAX_DEDUPE_RANGE)
            .then_some(alignment),
    )
}

pub fn range_alignment(backend: &super::NativeBackend, path: &Path) -> io::Result<Option<u64>> {
    if !validation_scope(path, true) {
        return Ok(None);
    }
    let (file, metadata) = backend.open_read_with_metadata(path)?;
    // Sharing is restricted to regular, single-link files owned by this user.
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.uid() != unsafe { libc::geteuid() }
    {
        return Ok(None);
    }
    file_alignment(&file)
}

/// Check that the open descriptor is still the file at the requested path.
/// Compare all change evidence with the last verified stamp.
fn revalidate(
    backend: &impl FilesystemBackend,
    file: &File,
    path: &Path,
    original: &FileStamp,
) -> io::Result<()> {
    let meta = file.metadata()?;
    let at_path = open_checked(path, false, original, backend)?.metadata()?;
    let stamp = backend.stamp(&meta);
    if !meta.is_file()
        || !at_path.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || stamp != *original
        || backend.stamp(&at_path) != stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed during range sharing",
        ));
    }
    Ok(())
}

/// A successful native share may update ctime. Accept only that change and
/// recheck the descriptor against the path before continuing.
fn refresh_after_share(
    backend: &impl FilesystemBackend,
    file: &File,
    path: &Path,
    previous: &FileStamp,
) -> io::Result<FileStamp> {
    let stamp = backend.stamp_file(file)?;
    if stamp.id != previous.id
        || stamp.length != previous.length
        || stamp.modified != previous.modified
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed during share",
        ));
    }
    revalidate(backend, file, path, &stamp)?;
    Ok(stamp)
}

fn stopped(bytes: u64, reason: ShareStop) -> io::Result<Deduplication> {
    if bytes > 0 {
        return Ok(Deduplication::Partial { bytes, reason });
    }
    match reason {
        ShareStop::Different => Ok(Deduplication::Different),
        ShareStop::Unsupported => Ok(Deduplication::Unsupported),
        ShareStop::Changed => Err(io::Error::new(io::ErrorKind::InvalidData, "file changed")),
        ShareStop::Cancelled => Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
        ShareStop::ShortResult => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid kernel result",
        )),
        ShareStop::Io(kind) => Err(io::Error::new(kind, "native range sharing failed")),
    }
}

fn error_stop(error: &io::Error) -> ShareStop {
    match error.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::ENOTTY | libc::EXDEV | libc::EINVAL) => {
            ShareStop::Unsupported
        }
        _ if matches!(
            error.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::NotFound
        ) =>
        {
            ShareStop::Changed
        }
        _ => ShareStop::Io(error.kind()),
    }
}

fn valid_ranges(ranges: &[DedupeRange], source: u64, target: u64, alignment: u64) -> bool {
    if ranges.is_empty() || ranges.len() > 8192 || alignment == 0 {
        return false;
    }
    let mut previous_end = 0;
    for range in ranges {
        let Some(source_end) = range.source_offset.checked_add(range.length) else {
            return false;
        };
        let Some(target_end) = range.target_offset.checked_add(range.length) else {
            return false;
        };
        if range.length == 0
            || range.source_offset % alignment != 0
            || range.target_offset % alignment != 0
            || range.length % alignment != 0
            || range.target_offset < previous_end
            || source_end > source
            || target_end > target
        {
            return false;
        }
        previous_end = target_end;
    }
    true
}

/// Share only kernel-verified, aligned ranges. A partial result reports the
/// number of bytes accepted before a change, cancellation or kernel refusal.
pub fn deduplicate_ranges(
    backend: &impl FilesystemBackend,
    source: (&Path, &FileStamp),
    target: (&Path, &FileStamp),
    ranges: &[DedupeRange],
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Deduplication> {
    deduplicate_impl(backend, source, target, ranges, cancelled, false)
}

fn deduplicate_impl(
    backend: &impl FilesystemBackend,
    source: (&Path, &FileStamp),
    target: (&Path, &FileStamp),
    ranges: &[DedupeRange],
    cancelled: &dyn Fn() -> bool,
    whole_file: bool,
) -> io::Result<Deduplication> {
    if !validation_scope(source.0, true) || !validation_scope(target.0, true) {
        return Ok(Deduplication::Unsupported);
    }
    if source.1.id.is_none()
        || target.1.id.is_none()
        || source.1.id == target.1.id
        || source.1.id.map(|id| id.volume) != target.1.id.map(|id| id.volume)
    {
        return Ok(Deduplication::Unsupported);
    }
    let src = open_checked(source.0, false, source.1, backend)?;
    let Some(alignment) = file_alignment(&src)? else {
        return Ok(Deduplication::Unsupported);
    };
    let dst = open_checked(target.0, true, target.1, backend)?;
    if file_alignment(&dst)? != Some(alignment)
        || !(valid_ranges(ranges, source.1.length, target.1.length, alignment)
            || (whole_file
                && ranges.len() == 1
                && ranges[0].source_offset == 0
                && ranges[0].target_offset == 0
                && ranges[0].length == source.1.length
                && ranges[0].length == target.1.length
                && ranges[0].length > 0))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid deduplication ranges",
        ));
    }
    let mut shared = 0;
    let mut source_stamp = source.1.clone();
    let mut target_stamp = target.1.clone();
    for range in ranges {
        let mut done = 0;
        while done < range.length {
            if cancelled() {
                return stopped(shared, ShareStop::Cancelled);
            }
            if let Err(error) = revalidate(backend, &src, source.0, &source_stamp)
                .and_then(|()| revalidate(backend, &dst, target.0, &target_stamp))
            {
                return stopped(shared, error_stop(&error));
            }
            let req = Request {
                src_offset: range.source_offset + done,
                src_length: (range.length - done).min(MAX_DEDUPE_RANGE),
                count: 1,
                reserved1: 0,
                reserved2: 0,
                dest_fd: i64::from(dst.as_raw_fd()),
                dest_offset: range.target_offset + done,
                bytes_deduped: 0,
                status: 0,
                reserved3: 0,
            };
            let (req, authorized) = safety::share(
                backend,
                &src,
                &dst,
                source.0,
                target.0,
                &source_stamp,
                &target_stamp,
                req,
                alignment,
            );
            if let Err(error) = authorized {
                if req.status == 0 && req.bytes_deduped > 0 && req.bytes_deduped <= req.src_length {
                    shared += req.bytes_deduped;
                }
                let reason = match req.status {
                    1 => ShareStop::Different,
                    n if n < 0 => error_stop(&io::Error::from_raw_os_error(n.saturating_neg())),
                    _ => error_stop(&error),
                };
                return stopped(shared, reason);
            }
            if req.status != 0 || req.bytes_deduped == 0 || req.bytes_deduped > req.src_length {
                let reason = match req.status {
                    1 => ShareStop::Different,
                    n if n < 0 => error_stop(&io::Error::from_raw_os_error(n.saturating_neg())),
                    _ => ShareStop::ShortResult,
                };
                return stopped(shared, reason);
            }
            shared += req.bytes_deduped;
            done += req.bytes_deduped;
            match refresh_after_share(backend, &src, source.0, &source_stamp).and_then(|s| {
                refresh_after_share(backend, &dst, target.0, &target_stamp).map(|d| (s, d))
            }) {
                Ok((s, d)) => {
                    source_stamp = s;
                    target_stamp = d;
                }
                Err(error) => return stopped(shared, error_stop(&error)),
            }
            if done % alignment != 0 && done < range.length {
                return stopped(shared, ShareStop::ShortResult);
            }
        }
    }
    Ok(Deduplication::Shared { bytes: shared })
}

pub fn deduplicate(
    backend: &impl FilesystemBackend,
    source: (&Path, &FileStamp),
    target: (&Path, &FileStamp),
) -> io::Result<Deduplication> {
    if source.1.length != target.1.length || source.1.length == 0 {
        return Ok(Deduplication::Unsupported);
    }
    deduplicate_impl(
        backend,
        source,
        target,
        &[DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: source.1.length,
        }],
        &|| false,
        true,
    )
}

// FIEMAP reports logical mappings, including extents shared with snapshots.
// Its physical addresses cannot establish exclusive bytes or volume recovery.
const FS_IOC_FIEMAP: libc::Ioctl = libc::_IOWR::<[u8; 32]>(b'f' as u32, 11);
const FIEMAP_EXTENT_LAST: u32 = 0x1;
const FIEMAP_EXTENT_ENCODED: u32 = 0x8;
const FIEMAP_EXTENT_SHARED: u32 = 0x2000;
// Unknown, delayed allocation, encrypted, unaligned, inline or tail.
const FIEMAP_UNCERTAIN: u32 =
    !(FIEMAP_EXTENT_LAST | FIEMAP_EXTENT_ENCODED | 0x800 | 0x1000 | FIEMAP_EXTENT_SHARED);

struct ExtentMap {
    extents: Vec<StorageExtent>,
    encoded_logical_bytes: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FiemapExtent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct FiemapPage {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [FiemapExtent; 128],
}

/// Read a bounded extent map without forcing writeback. Encoded extents are
/// unsuitable for physical cost estimates or range planning.
pub fn storage_extents(file: &File) -> io::Result<Option<Vec<StorageExtent>>> {
    Ok(mapped_extents(file)?
        .and_then(|map| (map.encoded_logical_bytes == 0).then_some(map.extents)))
}

fn mapped_extents(file: &File) -> io::Result<Option<ExtentMap>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular file",
        ));
    }
    let length = metadata.len();
    let mut cursor = 0u64;
    let mut result = Vec::new();
    let mut encoded_logical_bytes = 0u64;
    for _ in 0..32 {
        if cursor >= length {
            break;
        }
        let mut page = FiemapPage {
            start: cursor,
            length: length - cursor,
            flags: 0,
            mapped: 0,
            count: 128,
            reserved: 0,
            extents: [FiemapExtent::default(); 128],
        };
        // The repr(C) header is followed by 128 initialized extent slots.
        if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut page) } < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL) => Ok(None),
                _ => Err(error),
            };
        }
        if page.mapped > page.count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid fiemap count",
            ));
        }
        if page.mapped == 0 {
            return Ok(Some(ExtentMap {
                extents: result,
                encoded_logical_bytes,
            }));
        }
        let mut last = false;
        for extent in &page.extents[..page.mapped as usize] {
            let Some(end) = extent.logical.checked_add(extent.length) else {
                return Ok(None);
            };
            if extent.length == 0
                || extent.flags & FIEMAP_UNCERTAIN != 0
                || end <= cursor
                || (extent.logical < cursor && cursor != page.start)
                || last
            {
                return Ok(None);
            }
            let start = extent.logical.max(cursor).min(length);
            let clipped_end = end.min(length);
            // Unwritten extents contain zeros and cannot be reclaimed as data.
            if clipped_end > start && extent.flags & 0x800 == 0 {
                if extent.flags & FIEMAP_EXTENT_ENCODED != 0 {
                    encoded_logical_bytes += clipped_end - start;
                }
                result.push(StorageExtent {
                    offset: start,
                    length: clipped_end - start,
                    shared: extent.flags & FIEMAP_EXTENT_SHARED != 0,
                });
            }
            cursor = end;
            last = extent.flags & FIEMAP_EXTENT_LAST != 0;
        }
        if last {
            return Ok(Some(ExtentMap {
                extents: result,
                encoded_logical_bytes,
            }));
        }
    }
    if cursor >= length || length == 0 {
        Ok(Some(ExtentMap {
            extents: result,
            encoded_logical_bytes,
        }))
    } else {
        Ok(None)
    }
}

/// Allocation includes shared blocks and is not exclusive physical usage.
pub fn storage_usage(file: &File) -> io::Result<StorageUsage> {
    let before = file.metadata()?;
    let usage = storage_usage_inner(file, &before)?;
    let after = file.metadata()?;
    if before.dev() != after.dev()
        || before.ino() != after.ino()
        || before.len() != after.len()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
        || before.blocks() != after.blocks()
    {
        return Ok(StorageUsage::default());
    }
    Ok(usage)
}

fn storage_usage_inner(file: &File, metadata: &std::fs::Metadata) -> io::Result<StorageUsage> {
    let mut allocated_bytes = metadata.blocks().checked_mul(512);
    if file_alignment(file)?.is_none() {
        return Ok(StorageUsage {
            allocated_bytes,
            shared_logical_bytes: None,
            backing_extent_bytes: None,
        });
    }
    let map = mapped_extents(file)?;
    let btrfs = filesystem_type(file)? == 0x9123_683e;
    let backing_extent_bytes = if btrfs {
        match map.as_ref() {
            Some(map) => btrfs::backing_extent_bytes(file, metadata, map)?,
            None => None,
        }
    } else {
        None
    };
    // Btrfs st_blocks counts logical allocated blocks for compressed extents.
    // FIEMAP does not expose their compressed disk length.
    if btrfs && map.as_ref().is_none_or(|map| map.encoded_logical_bytes > 0) {
        allocated_bytes = None;
    }
    let shared_logical_bytes = map.map(|map| {
        map.extents
            .iter()
            .filter(|extent| extent.shared)
            .map(|extent| extent.length)
            .sum()
    });
    Ok(StorageUsage {
        allocated_bytes,
        shared_logical_bytes,
        backing_extent_bytes,
    })
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
