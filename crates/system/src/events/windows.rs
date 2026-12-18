//! Read-only NTFS USN Journal hints. Access may require elevation. Any
//! unsupported volume, journal discontinuity or ambiguous record reconciles.
use super::{Changes, Checkpoint, usn};
use std::{
    collections::HashSet,
    ffi::{OsString, c_void},
    io, mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_DESCRIPTOR,
        FILE_ID_DESCRIPTOR_0, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileIdType, GetFinalPathNameByHandleW, GetVolumeInformationW,
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, OPEN_EXISTING, OpenFileById,
        VOLUME_NAME_GUID,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0,
            USN_JOURNAL_DATA_V0, USN_REASON_FILE_DELETE, USN_REASON_HARD_LINK_CHANGE,
            USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME,
            USN_REASON_REPARSE_POINT_CHANGE,
        },
    },
};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const MAX_BATCHES: usize = 128;
const MAX_RECORDS: usize = 8192;
const AMBIGUOUS: u32 = USN_REASON_FILE_DELETE
    | USN_REASON_HARD_LINK_CHANGE
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_REPARSE_POINT_CHANGE;

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // A successful CreateFileW/OpenFileById returns a new, owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.cast()) })
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle().cast()
}

fn open(path: &[u16], access: u32, flags: u32) -> io::Result<OwnedHandle> {
    // The path is NUL terminated and remains alive for the call.
    owned(unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            SHARE,
            ptr::null(),
            OPEN_EXISTING,
            flags,
            ptr::null_mut(),
        )
    })
}

fn final_path(handle: &OwnedHandle) -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    // The output buffer has the advertised capacity.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            raw(handle),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            VOLUME_NAME_GUID,
        )
    } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(OsString::from_wide(&buffer[..length]).into())
}

struct Volume {
    handle: OwnedHandle,
    root: PathBuf,
    identity: [u8; 32],
}

fn volume(root: &Path) -> io::Result<Volume> {
    let root_wide = wide(root);
    let mut mount = vec![0u16; 32_768];
    // All buffers are NUL terminated or sized for the provided capacity.
    if unsafe { GetVolumePathNameW(root_wide.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut fs_name = [0u16; 64];
    if unsafe {
        GetVolumeInformationW(
            mount.as_ptr(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let fs_end = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    if !OsString::from_wide(&fs_name[..fs_end]).eq_ignore_ascii_case("NTFS") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "USN hints require NTFS",
        ));
    }
    let mut name = vec![0u16; 128];
    if unsafe {
        GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let end = name
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid volume name"))?;
    if end == 0 || name[end - 1] != b'\\' as u16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid volume name",
        ));
    }
    // CreateFileW opens a volume when its trailing backslash is removed.
    name[end - 1] = 0;
    let handle = open(&name, GENERIC_READ, 0)?;
    let root_handle = open(
        &root_wide,
        FILE_READ_ATTRIBUTES,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    let root = final_path(&root_handle)?;
    let mut hash = blake3::Hasher::new();
    for unit in name[..end - 1]
        .iter()
        .copied()
        .chain(root.as_os_str().encode_wide())
    {
        hash.update(&unit.to_le_bytes());
    }
    Ok(Volume {
        handle,
        root,
        identity: *hash.finalize().as_bytes(),
    })
}

fn journal(volume: &Volume) -> io::Result<USN_JOURNAL_DATA_V0> {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut returned = 0u32;
    // The output points to a fully initialized V0 structure.
    let ok = unsafe {
        DeviceIoControl(
            raw(&volume.handle),
            FSCTL_QUERY_USN_JOURNAL,
            ptr::null(),
            0,
            ptr::from_mut(&mut data).cast(),
            mem::size_of_val(&data) as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if returned < mem::size_of_val(&data) as u32
        || data.NextUsn < data.FirstUsn
        || data.NextUsn < data.LowestValidUsn
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid USN journal state",
        ));
    }
    Ok(data)
}

fn checkpoint(volume: &Volume, data: &USN_JOURNAL_DATA_V0) -> Checkpoint {
    let mut bytes = vec![2];
    bytes.extend(volume.identity);
    bytes.extend(data.UsnJournalID.to_le_bytes());
    bytes.extend(data.NextUsn.to_le_bytes());
    Checkpoint(bytes)
}

pub(super) fn capture(root: &Path) -> io::Result<Checkpoint> {
    let volume = volume(root)?;
    Ok(checkpoint(&volume, &journal(&volume)?))
}

fn file_by_id(volume: &Volume, id: u64) -> io::Result<OwnedHandle> {
    let descriptor = FILE_ID_DESCRIPTOR {
        dwSize: mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 },
    };
    // The descriptor refers to the same volume as the journal.
    owned(unsafe {
        OpenFileById(
            raw(&volume.handle),
            &descriptor,
            FILE_READ_ATTRIBUTES,
            SHARE,
            ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    })
}

fn replay(root: &Path, old: &Checkpoint) -> io::Result<Changes> {
    let bytes = old.as_bytes();
    if bytes.len() != 49 || bytes[0] != 2 {
        return Ok(Changes::Reconcile);
    }
    let volume = volume(root)?;
    if bytes[1..33] != volume.identity {
        return Ok(Changes::Reconcile);
    }
    let old_id = u64::from_le_bytes(bytes[33..41].try_into().map_err(|_| invalid())?);
    let start = i64::from_le_bytes(bytes[41..49].try_into().map_err(|_| invalid())?);
    let data = journal(&volume)?;
    if old_id != data.UsnJournalID
        || start < data.FirstUsn
        || start < data.LowestValidUsn
        || start > data.NextUsn
    {
        return Ok(Changes::Reconcile);
    }
    let mut cursor = start;
    let mut ids = HashSet::new();
    let mut records = 0usize;
    let mut buffer = vec![0u8; 64 * 1024];
    for _ in 0..MAX_BATCHES {
        if cursor >= data.NextUsn {
            break;
        }
        let input = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: cursor,
            ReasonMask: u32::MAX,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: old_id,
        };
        let mut returned = 0u32;
        // Input and output remain valid until this synchronous call returns.
        let ok = unsafe {
            DeviceIoControl(
                raw(&volume.handle),
                FSCTL_READ_USN_JOURNAL,
                ptr::from_ref(&input).cast::<c_void>(),
                mem::size_of_val(&input) as u32,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 || returned as usize > buffer.len() {
            return Ok(Changes::Reconcile);
        }
        let Some((next, batch)) = usn::decode(&buffer[..returned as usize]) else {
            return Ok(Changes::Reconcile);
        };
        if next <= cursor {
            return Ok(Changes::Reconcile);
        }
        let mut last = cursor;
        for record in batch {
            if record.usn < last || record.usn >= next {
                return Ok(Changes::Reconcile);
            }
            last = record.usn;
            if record.usn >= data.NextUsn {
                break;
            }
            records += 1;
            if records > MAX_RECORDS
                || record.reason & AMBIGUOUS != 0
                || record.attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                    != 0
            {
                return Ok(Changes::Reconcile);
            }
            ids.insert(record.file_id);
        }
        cursor = next;
    }
    if cursor < data.NextUsn {
        return Ok(Changes::Reconcile);
    }
    let mut paths = Vec::new();
    for id in ids {
        let handle = file_by_id(&volume, id)?;
        let path = final_path(&handle)?;
        let Ok(relative) = path.strip_prefix(&volume.root) else {
            continue;
        };
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Ok(Changes::Reconcile);
        }
        paths.push(root.join(relative));
    }
    // A reset or truncation while replaying invalidates the interval.
    let after = journal(&volume)?;
    if after.UsnJournalID != old_id || start < after.FirstUsn || start < after.LowestValidUsn {
        return Ok(Changes::Reconcile);
    }
    let verify = self::volume(root)?;
    if verify.identity != volume.identity {
        return Ok(Changes::Reconcile);
    }
    paths.sort();
    paths.dedup();
    Ok(Changes::Hints {
        paths,
        checkpoint: checkpoint(&volume, &data),
    })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid USN checkpoint")
}

pub(super) fn changes(root: &Path, old: &Checkpoint) -> io::Result<Changes> {
    // Failure to open the volume or any file is an ordinary fallback.
    Ok(replay(root, old).unwrap_or(Changes::Reconcile))
}
