//! Stable APFS volume identity for disposable index hints.
use std::{ffi::CString, fs::File, io, os::fd::AsRawFd, os::unix::ffi::OsStrExt, path::Path};

pub fn volume_id(path: &Path) -> io::Result<String> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // statfs initializes the structure on success. Volume attributes must be
    // requested at the mount point rather than at an arbitrary file.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    volume_uuid(&stat)
}

pub fn file_volume_id(file: &File) -> io::Result<String> {
    // fstatfs initializes stat on success, binding the volume to the descriptor.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    volume_uuid(&stat)
}

fn volume_uuid(stat: &libc::statfs) -> io::Result<String> {
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // The returned attribute buffer begins with its u32 length, followed by
    // the 16-byte volume UUID. The mount name is NUL terminated by statfs.
    let mut buffer = [0_u32; 5];
    let result = unsafe {
        libc::getattrlist(
            stat.f_mntonname.as_ptr(),
            (&raw mut attrs).cast(),
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if buffer[0] != 20 || buffer[1..].iter().all(|word| *word == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "volume UUID unavailable",
        ));
    }
    let uuid = buffer[1..]
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(format!("macos:{uuid}"))
}
