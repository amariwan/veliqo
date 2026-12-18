//! Descriptor relative opening without following symlinks.
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};

/// Open every component without following symlinks. Parent traversal is refused.
pub(super) fn open_no_symlinks(path: &Path, write: bool) -> io::Result<File> {
    let mut parts = path.components().peekable();
    let root = if matches!(parts.peek(), Some(Component::RootDir)) {
        parts.next();
        "/"
    } else {
        "."
    };
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    loop {
        let part = match parts.next() {
            Some(Component::Normal(name)) => CString::new(name.as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?,
            Some(Component::CurDir) => continue,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe path")),
        };
        let flags = if parts.peek().is_some() {
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
        } else {
            (if write { libc::O_RDWR } else { libc::O_RDONLY })
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC
        };
        // openat returns an owned descriptor on success.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), part.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if parts.peek().is_none() {
            return Ok(File::from(fd));
        }
        dir = File::from(fd);
    }
}
