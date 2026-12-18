//! Bounded APFS traversal using the same bulk attributes as the native scanner.
use super::Options;
use crate::{
    apfs::sys,
    core::portable::FileEntry,
    domain::filesystem::{FileId, FileStamp},
};
use std::{
    collections::VecDeque,
    ffi::OsString,
    io,
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

struct Frame {
    path: PathBuf,
    fd: OwnedFd,
    id: FileId,
    pending: VecDeque<Item>,
}

enum Item {
    Directory(PathBuf, FileId),
    File(FileEntry),
}

/// At most one attribute page is retained per directory level.
pub(super) struct LiveFiles<'a> {
    options: &'a Options,
    stack: Vec<Frame>,
    buffer: Vec<u8>,
}

fn timestamp(time: sys::Timespec) -> Option<SystemTime> {
    let nanos = u32::try_from(time.nsec)
        .ok()
        .filter(|n| *n < 1_000_000_000)?;
    let seconds = Duration::from_secs(time.sec.unsigned_abs());
    let base = if time.sec < 0 {
        SystemTime::UNIX_EPOCH.checked_sub(seconds)?
    } else {
        SystemTime::UNIX_EPOCH.checked_add(seconds)?
    };
    base.checked_add(Duration::from_nanos(u64::from(nanos)))
}

fn directory_id(stat: &libc::stat) -> FileId {
    FileId {
        volume: u64::from(stat.st_dev as u32),
        file: u128::from(stat.st_ino),
    }
}

impl<'a> LiveFiles<'a> {
    pub(super) fn new(root: &Path, options: &'a Options) -> io::Result<Self> {
        let mut files = Self {
            options,
            stack: Vec::new(),
            buffer: vec![0; 128 * 1024],
        };
        files.enter(root, None)?;
        Ok(files)
    }

    fn enter(&mut self, path: &Path, expected: Option<FileId>) -> io::Result<()> {
        if self.stack.len() >= 512 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "content plan directory depth exceeded",
            ));
        }
        let fd = sys::open(
            path,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY,
        )?;
        let id = directory_id(&sys::fstat(fd.as_raw_fd())?);
        if expected.is_some_and(|expected| expected != id)
            || self.stack.iter().any(|frame| frame.id == id)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "directory identity changed or cycled",
            ));
        }
        self.stack.push(Frame {
            path: path.to_path_buf(),
            fd,
            id,
            pending: VecDeque::new(),
        });
        Ok(())
    }

    fn next_file(&mut self) -> io::Result<Option<FileEntry>> {
        loop {
            let Some(frame) = self.stack.last_mut() else {
                return Ok(None);
            };
            if let Some(item) = frame.pending.pop_front() {
                match item {
                    Item::Directory(path, id) => self.enter(&path, Some(id))?,
                    Item::File(file) => return Ok(Some(file)),
                }
                continue;
            }

            let mut failure = None;
            let path = &frame.path;
            let pending = &mut frame.pending;
            let options = self.options;
            let count = sys::list_dir_page(frame.fd.as_raw_fd(), &mut self.buffer, |entry| {
                if failure.is_some() {
                    return;
                }
                if entry.error != 0 {
                    failure = Some(io::Error::from_raw_os_error(entry.error as i32));
                    return;
                }
                if options
                    .excludes
                    .iter()
                    .any(|name| name.as_os_str() == entry.name)
                {
                    return;
                }
                let id = FileId {
                    volume: u64::from(entry.dev),
                    file: u128::from(entry.ino),
                };
                if entry.objtype == sys::VDIR {
                    if entry.ext_flags & sys::EF_IS_SYNC_ROOT == 0
                        && !crate::policy::protection::directory_name(entry.name)
                    {
                        pending.push_back(Item::Directory(path.join(entry.name), id));
                    }
                } else if entry.objtype == sys::VREG
                    && entry.size >= options.min_size
                    && !crate::policy::protection::file_name(entry.name)
                {
                    if entry.generation == 0 {
                        failure = Some(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "file may be mapped for writing",
                        ));
                        return;
                    }
                    let Some(modified) = timestamp(entry.mtime) else {
                        failure = Some(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid file timestamp",
                        ));
                        return;
                    };
                    pending.push_back(Item::File(FileEntry {
                        path: path.join(OsString::from(entry.name)),
                        stamp: FileStamp {
                            id: Some(id),
                            length: entry.size,
                            modified: Some(modified),
                            change: Some((entry.ctime.sec, entry.ctime.nsec)),
                        },
                    }));
                }
            })?;
            if let Some(error) = failure {
                return Err(error);
            }
            if count == 0 {
                self.stack.pop();
            }
        }
    }
}

impl Iterator for LiveFiles<'_> {
    type Item = io::Result<FileEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_file().transpose()
    }
}
