//! Windows volume and handle inspection. Existing files are never replaced.
//!
//! The native clone operation copies data into a new delete-on-close staging
//! file. It cannot safely compare and share an existing file atomically, so
//! portable deduplication remains disabled.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use veliqo_domain::filesystem::{
    Capabilities, CompressionState, FileId, FileStamp, StorageUsage, Support, VolumeFeatures,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
    Storage::FileSystem::{
        COMPRESSION_FORMAT_DEFAULT, DELETE, FILE_BASIC_INFO, FILE_COMPRESSION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileBasicInfo, FileCompressionInfo,
        FileIdInfo, FileStandardInfo, GetDiskFreeSpaceW, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, GetVolumePathNameW,
        VOLUME_NAME_GUID,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_DUPLICATE_EXTENTS_TO_FILE, FSCTL_GET_COMPRESSION, FSCTL_SET_COMPRESSION},
        SystemServices::{
            FILE_FILE_COMPRESSION, FILE_NAMED_STREAMS, FILE_PERSISTENT_ACLS,
            FILE_SUPPORTS_BLOCK_REFCOUNTING, FILE_SUPPORTS_REPARSE_POINTS,
            FILE_SUPPORTS_SPARSE_FILES,
        },
    },
};

fn require_validation(source: &Path, scratch: &Path) -> io::Result<()> {
    let allowed = cfg!(all(feature = "native-fs-validation", debug_assertions))
        && std::env::var_os("VELIQO_NATIVE_VALIDATION_ROOT")
            .is_some_and(|root| super::common::fixture_paths(Path::new(&root), source, scratch));
    if !allowed {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native Windows mutation requires an explicit debug validation fixture",
        ));
    }
    Ok(())
}

fn handle(file: &File) -> HANDLE {
    file.as_raw_handle() as HANDLE
}

fn inspection_handle(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn query<T: Default>(file: &File, class: i32) -> io::Result<T> {
    let mut value = T::default();
    // The information class must match T at each call site.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            class,
            (&mut value as *mut T).cast(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

pub fn stamp_file(file: &File) -> io::Result<FileStamp> {
    let id: FILE_ID_INFO = query(file, FileIdInfo)?;
    let basic: FILE_BASIC_INFO = query(file, FileBasicInfo)?;
    let metadata = file.metadata()?;
    Ok(FileStamp {
        id: Some(FileId {
            volume: id.VolumeSerialNumber,
            file: u128::from_le_bytes(id.FileId.Identifier),
        }),
        length: metadata.len(),
        modified: metadata.modified().ok(),
        change: windows_change_time(basic.ChangeTime),
    })
}

fn windows_change_time(ticks: i64) -> Option<(i64, i64)> {
    const WINDOWS_TO_UNIX_TICKS: i64 = 116_444_736_000_000_000;
    let unix_ticks = ticks.checked_sub(WINDOWS_TO_UNIX_TICKS)?;
    (ticks != 0).then(|| {
        (
            unix_ticks.div_euclid(10_000_000),
            unix_ticks.rem_euclid(10_000_000) * 100,
        )
    })
}

/// A volume GUID identifies the volume even if drive letters or mount paths change.
fn volume_guid(file: &File) -> io::Result<String> {
    let mut buffer = vec![0u16; 32768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            handle(file),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            VOLUME_NAME_GUID,
        )
    };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize >= buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "volume path too long",
        ));
    }
    let name = String::from_utf16_lossy(&buffer[..length as usize]);
    let end = name
        .find('}')
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "volume GUID unavailable"))?;
    if !name
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\Volume{"))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume GUID unavailable",
        ));
    }
    Ok(name[..=end].to_ascii_lowercase())
}

pub fn volume_id(path: &Path) -> io::Result<String> {
    volume_guid(&inspection_handle(path)?)
}

pub fn stamp_path(path: &Path) -> io::Result<FileStamp> {
    stamp_file(&inspection_handle(path)?)
}

/// Observe allocation for the unnamed stream. Windows does not expose a
/// reliable per-file count of exclusively owned or shared physical blocks.
pub fn storage_usage(file: &File) -> io::Result<StorageUsage> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_SPARSE_FILE,
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular file",
        ));
    }
    // Compression set through FSCTL_SET_COMPRESSION is not always reflected
    // in the cached attributes of an open handle, so ask the filesystem too.
    let compressed =
        metadata.file_attributes() & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0
            || compression_state(file).is_ok_and(|state| state == CompressionState::Enabled);
    let allocation = if compressed {
        let info: FILE_COMPRESSION_INFO = query(file, FileCompressionInfo)?;
        info.CompressedFileSize
    } else {
        let info: FILE_STANDARD_INFO = query(file, FileStandardInfo)?;
        info.AllocationSize
    };
    Ok(StorageUsage {
        allocated_bytes: u64::try_from(allocation).ok(),
        shared_logical_bytes: None,
        backing_extent_bytes: None,
    })
}

fn volume_info(file: &File) -> io::Result<(String, u32)> {
    let mut name = [0u16; 64];
    let mut flags = 0;
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle(file),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok((
        String::from_utf16_lossy(&name[..end]).to_ascii_lowercase(),
        flags,
    ))
}

pub fn capabilities(path: &Path) -> io::Result<Capabilities> {
    let (name, _) = volume_info(&inspection_handle(path)?)?;
    // FSCTL cloning overwrites destination data without comparing it. No
    // existing-file mutation is safe through this portable contract.
    Ok(Capabilities::read_only(if name.is_empty() {
        "unknown".into()
    } else {
        name
    }))
}

fn features(name: &str, flags: u32) -> VolumeFeatures {
    VolumeFeatures {
        block_clone: if name.eq_ignore_ascii_case("refs")
            && flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0
        {
            Support::Conditional
        } else {
            Support::Unsupported
        },
        compression: if name.eq_ignore_ascii_case("ntfs") && flags & FILE_FILE_COMPRESSION != 0 {
            Support::Conditional
        } else {
            Support::Unsupported
        },
        persistent_acls: Some(flags & FILE_PERSISTENT_ACLS != 0),
        named_streams: Some(flags & FILE_NAMED_STREAMS != 0),
        sparse_files: Some(flags & FILE_SUPPORTS_SPARSE_FILES != 0),
        reparse_points: Some(flags & FILE_SUPPORTS_REPARSE_POINTS != 0),
    }
}

pub fn volume_features(path: &Path) -> io::Result<VolumeFeatures> {
    let (name, flags) = volume_info(&inspection_handle(path)?)?;
    Ok(features(&name, flags))
}

pub fn compression_state(file: &File) -> io::Result<CompressionState> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_COMPRESSED;
    let (name, flags) = volume_info(file)?;
    if features(&name, flags).compression == Support::Unsupported {
        return Ok(CompressionState::Unsupported);
    }
    // A filter driver (WOF) can compress a file while FSCTL_GET_COMPRESSION
    // reports no NTFS format, so the attribute is evidence too.
    let attribute = file.metadata()?.file_attributes() & FILE_ATTRIBUTE_COMPRESSED != 0;
    let mut format: u16 = 0;
    let mut returned = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle(file),
            FSCTL_GET_COMPRESSION,
            std::ptr::null(),
            0,
            (&mut format as *mut u16).cast(),
            size_of::<u16>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if returned != size_of::<u16>() as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid compression response",
        ));
    }
    Ok(if attribute || format != 0 {
        CompressionState::Enabled
    } else {
        CompressionState::Disabled
    })
}

#[repr(C)]
struct DuplicateExtentsData {
    file_handle: HANDLE,
    source_file_offset: i64,
    target_file_offset: i64,
    byte_count: i64,
}

// Obtain the volume's cluster size. The source and destination handles are
// independently checked for volume identity before this value is used.
fn cluster_size(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut root = vec![0u16; 32768];
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    let ok = unsafe {
        GetDiskFreeSpaceW(
            root.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free,
            &mut total,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let size = u64::from(sectors) * u64::from(bytes);
    if !size.is_power_of_two() || size > 1 << 20 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "invalid cluster size",
        ));
    }
    Ok(size)
}

fn clone_range(source: &File, destination: &File, offset: u64, length: u64) -> io::Result<()> {
    let data = DuplicateExtentsData {
        file_handle: handle(source),
        source_file_offset: i64::try_from(offset).map_err(|_| io::ErrorKind::InvalidInput)?,
        target_file_offset: i64::try_from(offset).map_err(|_| io::ErrorKind::InvalidInput)?,
        byte_count: i64::try_from(length).map_err(|_| io::ErrorKind::InvalidInput)?,
    };
    let mut returned = 0;
    // The destination is exclusively owned by this operation. This control
    // code replaces its extents, so it is never called on an existing file.
    let ok = unsafe {
        DeviceIoControl(
            handle(destination),
            FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            (&data as *const DuplicateExtentsData).cast(),
            size_of::<DuplicateExtentsData>() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn new_scratch(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
    } else {
        Ok(())
    }
}

fn set_scratch_compression(file: &File, format: u16) -> io::Result<()> {
    let mut returned = 0;
    // The caller supplies only an exclusively owned, delete-on-close scratch file.
    let ok = unsafe {
        DeviceIoControl(
            handle(file),
            FSCTL_SET_COMPRESSION,
            (&format as *const u16).cast(),
            size_of::<u16>() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Evaluate NTFS compression on a new, exclusive, delete-on-close file.
/// Only the unnamed data stream is copied. The source is never modified.
pub fn evaluate_ntfs_compression(
    source_path: &Path,
    scratch_path: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<crate::backend::CompressionEvaluation> {
    require_validation(source_path, scratch_path)?;
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SPARSE_FILE,
    };
    const HARD_LIMIT: u64 = 256 << 20;
    let mut source = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source_path)?;
    let metadata = source.metadata()?;
    let disallowed = FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_SPARSE_FILE;
    if !metadata.is_file() || metadata.file_attributes() & disallowed != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported source attributes",
        ));
    }
    if compression_state(&source)? != CompressionState::Disabled {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "uncompressed NTFS source required",
        ));
    }
    let original = stamp_file(&source)?;
    if original.length == 0 || original.length > max_bytes.min(HARD_LIMIT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source exceeds evaluation limits or is empty",
        ));
    }
    let volume = volume_guid(&source)?;
    let uncompressed_allocated_bytes = storage_usage(&source)?.allocated_bytes;
    check_cancelled(cancelled)?;
    let mut scratch = new_scratch(scratch_path)?;
    if volume_guid(&scratch)? != volume {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "different volumes",
        ));
    }
    // Enable compression before writing so NTFS compresses the data on the way
    // in; toggling compression after a cached write may leave allocation unchanged.
    if compression_state(&scratch)? != CompressionState::Enabled {
        set_scratch_compression(&scratch, COMPRESSION_FORMAT_DEFAULT)?;
    }
    let (mut input, mut output) = ([0u8; 65536], [0u8; 65536]);
    let mut remaining = original.length;
    while remaining > 0 {
        check_cancelled(cancelled)?;
        let count = remaining.min(input.len() as u64) as usize;
        source.read_exact(&mut input[..count])?;
        scratch.write_all(&input[..count])?;
        remaining -= count as u64;
    }
    scratch.sync_all()?;
    check_cancelled(cancelled)?;
    if compression_state(&scratch)? != CompressionState::Enabled {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "NTFS did not enable compression",
        ));
    }
    source.seek(SeekFrom::Start(0))?;
    scratch.seek(SeekFrom::Start(0))?;
    remaining = original.length;
    while remaining > 0 {
        check_cancelled(cancelled)?;
        let count = remaining.min(input.len() as u64) as usize;
        source.read_exact(&mut input[..count])?;
        scratch.read_exact(&mut output[..count])?;
        if input[..count] != output[..count] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compressed data differs",
            ));
        }
        remaining -= count as u64;
    }
    if stamp_file(&source)? != original {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "source changed"));
    }
    Ok(crate::backend::CompressionEvaluation {
        logical_bytes: original.length,
        uncompressed_allocated_bytes,
        compressed_allocated_bytes: storage_usage(&scratch)?.allocated_bytes,
        encoded_logical_bytes: None,
        uncompressed_backing_extent_bytes: None,
        compressed_backing_extent_bytes: None,
    })
}

/// Create a data-only staging file which is deleted when its handle closes.
/// This does not preserve metadata for replacement and is never used to
/// replace a user file. Sparse, encrypted and compressed inputs are declined.
pub fn stage_block_clone(
    source_path: &Path,
    scratch_path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<File> {
    require_validation(source_path, scratch_path)?;
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_INTEGRITY_STREAM,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
    };
    // Deny write/delete sharing while staging. create_new prevents overwrites.
    let mut source = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source_path)?;
    let meta = source.metadata()?;
    // Cloning requires matching integrity-stream and sparse settings between
    // source and destination. A fresh scratch file cannot guarantee either, so
    // such sources are declined rather than cloned into an incompatible file.
    let disallowed = FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_INTEGRITY_STREAM
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_SPARSE_FILE;
    if !meta.is_file() || meta.file_attributes() & disallowed != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported source attributes",
        ));
    }
    let (name, flags) = volume_info(&source)?;
    if features(&name, flags).block_clone != Support::Conditional {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "block cloning unavailable",
        ));
    }
    let original = stamp_file(&source)?;
    let alignment = cluster_size(source_path)?;
    // One bounded request per native call; the tail is copied conventionally.
    let plan = crate::backend::common::clone_plan(original.length, alignment, 1 << 30)
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "invalid clone alignment"))?;
    if plan.requests.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no complete cluster to clone",
        ));
    }
    check_cancelled(cancelled)?;
    let mut destination = new_scratch(scratch_path)?;
    if volume_guid(&destination)? != volume_guid(&source)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "different volumes",
        ));
    }
    destination.set_len(original.length)?;
    for request in &plan.requests {
        check_cancelled(cancelled)?;
        clone_range(&source, &destination, request.offset, request.length)?;
    }
    // A final incomplete cluster is copied conventionally.
    source.seek(SeekFrom::Start(plan.tail_offset))?;
    destination.seek(SeekFrom::Start(plan.tail_offset))?;
    let mut tail = vec![0; plan.tail_length as usize];
    source.read_exact(&mut tail)?;
    destination.write_all(&tail)?;
    // Verify the staged contents through the same handles before returning.
    source.seek(SeekFrom::Start(0))?;
    destination.seek(SeekFrom::Start(0))?;
    let (mut a, mut b) = ([0u8; 65536], [0u8; 65536]);
    let mut remaining = original.length;
    while remaining > 0 {
        check_cancelled(cancelled)?;
        let count = remaining.min(a.len() as u64) as usize;
        source.read_exact(&mut a[..count])?;
        destination.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "staged data differs",
            ));
        }
        remaining -= count as u64;
    }
    if stamp_file(&source)? != original {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "source changed"));
    }
    destination.seek(SeekFrom::Start(0))?;
    Ok(destination)
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
