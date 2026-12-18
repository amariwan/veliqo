//! Atomic replacement of a file by a new file (a clone or a compressed copy) that keeps the
//! replaced file's metadata.
//!
//! All operations go through a descriptor of the file's directory, which was checked to be the
//! directory from the scan. Renaming a directory during the run therefore cannot make them act on
//! another directory.

use crate::scan::{Dir, File};
use crate::sys::{self, Timespec};
use std::collections::HashMap;
use std::ffi::{CStr, CString, OsStr};
use std::fs::File as OpenFile;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

mod authorization;

type NativeTransaction = veliqo_domain::safety::ExecutingTransaction;

/// A mutation may have reached the filesystem. Its journal entry must remain open.
#[derive(Debug)]
pub(crate) struct UncertainMutation(pub io::Error);

impl std::fmt::Display for UncertainMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mutation requires recovery: {}", self.0)
    }
}

impl std::error::Error for UncertainMutation {}

pub(crate) fn is_uncertain(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<UncertainMutation>())
}

/// Prefix fragment identifying Veliqo replacement temporary files.
pub const TMP_MARKER: &str = ".veliqo-tmp.";
/// Marks a temporary file as created by this tool until the replaced file's extended attributes
/// overwrite it, so that a later run only removes files it owns.
pub const TMP_XATTR: &CStr = c"io.github.amariwan.veliqo.tmp";
/// Suffix of a replaced file that changed while it was being replaced.
pub const CHANGED_SUFFIX: &str = ".veliqo-changed";

/// Cname for replace.
pub fn cname(name: &OsStr) -> io::Result<CString> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a single file name",
        ));
    }
    CString::new(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "file name contains a NUL byte"))
}

/// An open directory, checked to be the directory that the scan found at its path.
pub struct DirFd<'a> {
    fd: OwnedFd,
    index: u32,
    /// Directory handle retained for descriptor relative operations.
    pub dir: &'a Dir,
    touched: &'a TouchedDirs,
}

impl<'a> DirFd<'a> {
    /// Open the scanned directory by index and verify its identity before returning a descriptor.
    pub fn open(dirs: &'a [Dir], index: u32, touched: &'a TouchedDirs) -> io::Result<Self> {
        let dir = dirs.get(index as usize).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "directory index outside scan")
        })?;
        let fd = sys::open(
            &dir.path,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY,
        )?;
        let st = sys::fstat(fd.as_raw_fd())?;
        if st.st_ino != dir.ino || st.st_dev as u32 != dir.dev {
            return Err(changed());
        }
        Ok(DirFd {
            fd,
            index,
            dir,
            touched,
        })
    }

    /// Borrow the directory descriptor. It remains valid only while this handle is alive.
    pub fn raw(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Opens the file `name` in this directory for reading, refusing symlinks.
    pub fn open_file(&self, name: &OsStr) -> io::Result<OwnedFd> {
        let name = cname(name)?;
        let before = sys::fstatat(self.raw(), &name)?;
        if before.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(changed());
        }
        let fd = sys::openat(
            self.raw(),
            &name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )?;
        let after = sys::fstat(fd.as_raw_fd())?;
        if after.st_mode & libc::S_IFMT != libc::S_IFREG
            || after.st_dev != before.st_dev
            || after.st_ino != before.st_ino
        {
            return Err(changed());
        }
        Ok(fd)
    }

    fn ino_of(&self, name: &CStr) -> Option<u64> {
        match sys::fstatat(self.raw(), name) {
            Ok(stat) => Some(stat.st_ino),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                self.touched.record_failure(
                    "file identity verification",
                    self.path_of(name),
                    error,
                );
                None
            }
        }
    }

    /// Construct the display path for a child name in this directory.
    pub fn path_of(&self, name: &CStr) -> PathBuf {
        self.dir.path.join(OsStr::from_bytes(name.to_bytes()))
    }

    /// Name-based operations cannot atomically verify an inode before unlinking it.
    /// Restrict mutations to directories where other users cannot replace our entries.
    fn ensure_exclusive_writes(&self) -> io::Result<()> {
        let stat = sys::fstat(self.raw())?;
        // geteuid has no preconditions and returns the effective user ID.
        let uid = unsafe { libc::geteuid() };
        if stat.st_uid != uid || stat.st_mode & 0o022 != 0 {
            return Err(unsupported("directory is not privately writable"));
        }
        acl_check(self.raw(), "directory has an ACL")
    }

    /// Runs `op`, which changes this directory's entries, so that the directory's modification
    /// time can be restored afterwards if nothing else changed the directory.
    fn modify<T>(&self, op: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.ensure_exclusive_writes()?;
        self.touched.modify(self, op)
    }
}

/// A temporary file next to the file it will replace, removed on drop unless it was swapped in.
pub struct Tmp<'d> {
    dir: &'d DirFd<'d>,
    name: CString,
    ino: u64,
    done: bool,
}

impl<'d> Tmp<'d> {
    /// Creates a temporary file with `create`, which gets a free name and must fail with
    /// `EEXIST` rather than replace an existing file.
    fn create(
        dir: &'d DirFd<'d>,
        create: impl Fn(&CStr) -> io::Result<OwnedFd>,
    ) -> io::Result<(Tmp<'d>, OwnedFd)> {
        #[cfg(test)]
        crate::faults::check(crate::faults::Point::Create)?;
        let mut attempts = 0;
        let (name, fd) = loop {
            let n = dir.touched.counter.fetch_add(1, Ordering::Relaxed);
            let name =
                CString::new(format!("{TMP_MARKER}{}.{n}", std::process::id())).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "temp name contains NUL")
                })?;
            match dir.modify(|| create(&name)) {
                Ok(fd) => break (name, fd),
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) && attempts < 100 => {
                    attempts += 1;
                }
                Err(e) => return Err(e),
            }
        };
        let st = match sys::fstat(fd.as_raw_fd()) {
            Ok(st) => st,
            Err(e) => {
                // The name may have been replaced before its identity could be checked.
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "cannot verify temporary file {}; left in place: {e}",
                        dir.path_of(&name).display()
                    ),
                ));
            }
        };
        let named = sys::fstatat(dir.raw(), &name);
        // Verify the descriptor and its name before changing any metadata.
        let uid = unsafe { libc::geteuid() };
        if st.st_mode & libc::S_IFMT != libc::S_IFREG
            || st.st_uid != uid
            || st.st_nlink != 1
            || !named.is_ok_and(|entry| entry.st_dev == st.st_dev && entry.st_ino == st.st_ino)
        {
            return Err(io::Error::other(format!(
                "cannot verify temporary file {}; left in place",
                dir.path_of(&name).display()
            )));
        }
        let tmp = Tmp {
            dir,
            name,
            ino: st.st_ino,
            done: false,
        };
        // A clone has the mode of its source, which may deny writing extended attributes.
        sys::fchmod(fd.as_raw_fd(), 0o600)?;
        sys::set_xattr(fd.as_raw_fd(), TMP_XATTR, b"", 0, 0)?;
        Ok((tmp, fd))
    }

    /// Creates an empty temporary file for reading and writing.
    pub fn new_file(dir: &'d DirFd<'d>) -> io::Result<(Tmp<'d>, OwnedFd)> {
        Tmp::create(dir, |name| {
            sys::openat(
                dir.raw(),
                name,
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
            )
        })
    }

    /// Creates a clone of the open file `source`, opened read-only (its mode may deny writing).
    pub fn clone_of(dir: &'d DirFd<'d>, source: &OwnedFd) -> io::Result<(Tmp<'d>, OwnedFd)> {
        Tmp::create(dir, |name| {
            sys::fclonefileat(source.as_raw_fd(), dir.raw(), name)?;
            sys::openat(
                dir.raw(),
                name,
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            )
            .map_err(|error| {
                // Opening failed, so the name cannot be safely unlinked.
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot verify cloned temporary file {}; left in place: {error}",
                        dir.path_of(name).display()
                    ),
                )
            })
        })
    }

    /// Authorize and install a staged replacement through the native safety kernel.
    pub(crate) fn replace_for(
        self,
        name: &OsStr,
        orig: OwnedFd,
        expected: Identity,
        keep_open: bool,
        action: veliqo_domain::certificate::CertificateAction,
        durability: veliqo_domain::certificate::Durability,
    ) -> io::Result<(Replaced, Option<OwnedFd>)> {
        authorization::replace(self, name, orig, expected, keep_open, action, durability)
    }

    // Low-level fault tests exercise the swap and rollback independently.
    #[cfg(test)]
    fn replace(
        self,
        name: &OsStr,
        orig: OwnedFd,
        expected: Identity,
        keep_open: bool,
    ) -> io::Result<(Replaced, Option<OwnedFd>)> {
        self.perform_replace(name, orig, expected, keep_open, None)
    }

    fn perform_replace(
        mut self,
        name: &OsStr,
        orig: OwnedFd,
        expected: Identity,
        keep_open: bool,
        _transaction: Option<&NativeTransaction>,
    ) -> io::Result<(Replaced, Option<OwnedFd>)> {
        if _transaction.is_none() && !cfg!(test) {
            return Err(unsupported("missing executing transaction"));
        }
        let dir = self.dir;
        let cname = cname(name)?;
        if dir.ino_of(&cname) != Some(expected.ino) || dir.ino_of(&self.name) != Some(self.ino) {
            return Err(changed());
        }
        let before = State::read(&orig)?;
        unchanged_fd(&orig, expected)?;
        let staged = if let Some(transaction) = _transaction {
            let staged = authorization::check_staged(dir, &self.name, &orig, transaction)?;
            let live =
                authorization::observe_named(dir, name, 0, transaction.binding().durability)?;
            if !transaction.matches(&live) {
                return Err(unsupported("target changed after staging"));
            }
            Some(staged)
        } else {
            None
        };
        #[cfg(test)]
        tests::BEFORE_SWAP.with_borrow_mut(|f| f.take().map(|f| f()));
        #[cfg(test)]
        crate::faults::check(crate::faults::Point::Swap)?;
        #[cfg(test)]
        if tests::take_swap_failure() {
            // Deterministic failed atomic replacement: the original file
            // stays in place and `self` is dropped, cleaning the temp copy.
            return Err(io::Error::other("injected swap failure"));
        }
        if let Some(transaction) = _transaction {
            // Recheck the named inode at the last possible point before the swap.
            let live =
                authorization::observe_named(dir, name, 0, transaction.binding().durability)?;
            if !transaction.matches(&live) {
                return Err(unsupported("target changed before swap"));
            }
        }
        dir.modify(|| sys::swap(dir.raw(), &self.name, &cname))?;
        self.done = true;
        // A crash here leaves both inodes available. On a simulated error, preserve the old
        // inode just as we do for a failed cleanup.
        #[cfg(test)]
        if let Err(error) = crate::faults::check(crate::faults::Point::Swapped) {
            dir.touched
                .record_failure("post-swap verification", dir.path_of(&self.name), error);
            let kept = self.keep(&cname, expected.ino);
            return Ok((kept, keep_open.then_some(orig)));
        }
        if dir.ino_of(&cname) != Some(self.ino) {
            let other = dir.ino_of(&self.name);
            dir.touched.keep_changed(dir);
            match dir.modify(|| sys::swap(dir.raw(), &self.name, &cname)) {
                Ok(()) if other.is_some() && dir.ino_of(&cname) == other => return Err(changed()),
                Ok(()) => {}
                Err(error) => dir.touched.record_failure(
                    "replacement rollback",
                    dir.path_of(&self.name),
                    error,
                ),
            }
            return Ok((self.keep(&cname, expected.ino), keep_open.then_some(orig)));
        }
        // The swap changed the replaced file's ctime, so only the rest of its state shows whether
        // it changed since the check.
        let swapped_out = dir.ino_of(&self.name);
        let installed_valid = match (_transaction, staged.as_ref()) {
            (Some(transaction), Some(staged)) => authorization::check_installed(
                dir,
                &cname,
                staged,
                &orig,
                transaction,
                expected.size,
            )
            .map_err(|error| {
                dir.touched.record_failure(
                    "installed file verification",
                    dir.path_of(&cname),
                    error,
                );
            })
            .is_ok(),
            (None, _) => cfg!(test),
            _ => false,
        };
        let unchanged = installed_valid
            && match State::read(&orig) {
                Ok(now) => now == before,
                Err(error) => {
                    dir.touched.record_failure(
                        "replaced file verification",
                        dir.path_of(&self.name),
                        error,
                    );
                    false
                }
            };
        if !installed_valid {
            let kept = self.keep(&cname, expected.ino);
            if let Replaced::KeptChanged(path) = kept {
                eprintln!(
                    "Veliqo retained an unverified replacement at {}",
                    path.display()
                );
            }
            return Err(io::Error::other(UncertainMutation(io::Error::other(
                "installed file could not be verified",
            ))));
        }
        // APFS frees the blocks of a removed file that is still open only some time after it is
        // closed, so it is closed first unless the caller needs it.
        let orig = keep_open.then_some(orig);
        if swapped_out == Some(expected.ino) && unchanged {
            match dir.modify(|| {
                #[cfg(test)]
                crate::faults::check(crate::faults::Point::Cleanup)?;
                sys::unlinkat(dir.raw(), &self.name)
            }) {
                Ok(()) => return Ok((Replaced::Clean, orig)),
                Err(error) => dir.touched.record_failure(
                    "replaced file cleanup",
                    dir.path_of(&self.name),
                    error,
                ),
            }
        }
        // The atomic swap placed the target at the temporary name. It may have been
        // replaced by an editor immediately before the swap, so preserve the inode
        // actually observed there rather than assuming it is the scanned inode.
        Ok((self.keep(&cname, swapped_out.unwrap_or(expected.ino)), orig))
    }

    /// Keeps the file at this file's name as `<name>.veliqo-changed`, or `<name>.veliqo-changed.<n>`
    /// if that name is taken, or where it is if no such name is free.
    fn keep(&self, name: &CStr, expected_ino: u64) -> Replaced {
        let dir = self.dir;
        if dir.ino_of(&self.name) != Some(expected_ino) {
            dir.touched.record_failure(
                "recovery file verification",
                dir.path_of(&self.name),
                changed(),
            );
            dir.touched.keep_changed(dir);
            return Replaced::KeptChanged(dir.path_of(&self.name));
        }
        let base = [name.to_bytes(), CHANGED_SUFFIX.as_bytes()].concat();
        let mut kept = None;
        for n in 1..100 {
            let bytes = if n == 1 {
                base.clone()
            } else {
                [&base[..], format!(".{n}").as_bytes()].concat()
            };
            let candidate = match CString::new(bytes) {
                Ok(candidate) => candidate,
                Err(error) => {
                    dir.touched.record_failure(
                        "recovery name creation",
                        dir.path_of(&self.name),
                        io::Error::new(io::ErrorKind::InvalidInput, error),
                    );
                    break;
                }
            };
            match dir.modify(|| sys::rename_excl(dir.raw(), &self.name, &candidate)) {
                Ok(()) => {
                    kept = Some(candidate);
                    break;
                }
                Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {}
                Err(error) => {
                    dir.touched
                        .record_failure("recovery rename", dir.path_of(&self.name), error);
                    break;
                }
            }
        }
        let kept = kept.unwrap_or_else(|| self.name.clone());
        dir.touched.keep_changed(dir);
        Replaced::KeptChanged(dir.path_of(&kept))
    }
}

impl Drop for Tmp<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let stat = match sys::fstatat(self.dir.raw(), &self.name) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.dir.touched.record_failure(
                    "temporary file verification",
                    self.dir.path_of(&self.name),
                    error,
                );
                return;
            }
        };
        if stat.st_ino != self.ino {
            self.dir.touched.record_failure(
                "temporary file cleanup",
                self.dir.path_of(&self.name),
                changed(),
            );
            return;
        }
        if let Err(error) = self
            .dir
            .modify(|| sys::unlinkat(self.dir.raw(), &self.name))
        {
            self.dir.touched.record_failure(
                "temporary file cleanup",
                self.dir.path_of(&self.name),
                error,
            );
        }
    }
}

/// How a replacement went.
#[must_use]
pub enum Replaced {
    /// Replacement finished without a remaining cleanup error.
    Clean,
    /// The replaced file changed between the last check and the swap, or another file took the
    /// new file's name. The file that was swapped out was kept at this path.
    KeptChanged(PathBuf),
}

#[derive(Debug)]
/// Indicates that a file no longer matches its observed identity.
pub struct Changed;

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("file changed during the run")
    }
}

impl std::error::Error for Changed {}

/// Changed for std::error::Error.
pub fn changed() -> io::Error {
    io::Error::other(Changed)
}

/// What identifies a file's content at one point in time. Writes through descriptors change the
/// ctime and the generation count, and user processes cannot set either. While a process has the
/// file mapped for writing, the generation count is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Inode number used to identify the file.
    pub ino: u64,
    /// Change time observed when the identity was recorded.
    pub ctime: Timespec,
    /// Last observed modification time.
    pub mtime: Timespec,
    /// File size in bytes.
    pub size: u64,
    /// Filesystem or index generation used to detect stale observations.
    pub generation: u32,
}

impl From<&File> for Identity {
    fn from(f: &File) -> Self {
        Identity {
            ino: f.ino,
            ctime: f.ctime,
            mtime: f.mtime,
            size: f.size,
            generation: f.generation,
        }
    }
}

impl Identity {
    /// Read the identity of an open descriptor. Returns an error if its metadata cannot be read.
    pub fn of(fd: &OwnedFd) -> io::Result<Identity> {
        let st = sys::fstat(fd.as_raw_fd())?;
        if st.st_mode & libc::S_IFMT != libc::S_IFREG || st.st_size < 0 {
            return Err(changed());
        }
        Ok(Identity {
            ino: st.st_ino,
            ctime: sys::ctime_of(&st),
            mtime: sys::mtime_of(&st),
            size: st.st_size as u64,
            generation: sys::gen_count(fd.as_raw_fd())?,
        })
    }
}

/// Fails if the open file `fd` is no longer the same, unmodified file as `expected`, or if a
/// process has it mapped for writing.
pub fn unchanged_fd(fd: &OwnedFd, expected: Identity) -> io::Result<()> {
    let now = Identity::of(fd)?;
    if now.generation == 0 {
        return Err(unsupported("mapped for writing"));
    }
    if now != expected {
        return Err(changed());
    }
    Ok(())
}

/// Verify both the volume and the file identity recorded by the scan.
pub fn unchanged_file(fd: &OwnedFd, file: &File) -> io::Result<()> {
    let stat = sys::fstat(fd.as_raw_fd())?;
    if stat.st_dev as u32 != file.dev {
        return Err(changed());
    }
    unchanged_fd(fd, file.into())
}

/// Compare the complete logical streams through their open descriptors. Hashes are useful
/// for planning and recovery, but never authorize a replacement on their own.
pub fn same_contents(left: &OwnedFd, right: &OwnedFd, size: u64) -> io::Result<bool> {
    #[cfg(test)]
    crate::faults::check(crate::faults::Point::ReadBack)?;
    for fd in [left, right] {
        let stat = sys::fstat(fd.as_raw_fd())?;
        if stat.st_size < 0 || stat.st_size as u64 != size {
            return Ok(false);
        }
    }
    let left = OpenFile::from(left.try_clone()?);
    let right = OpenFile::from(right.try_clone()?);
    let mut left_buf = vec![0; 64 * 1024];
    let mut right_buf = vec![0; left_buf.len()];
    let mut offset = 0;
    while offset < size {
        let length = (size - offset).min(left_buf.len() as u64) as usize;
        left.read_exact_at(&mut left_buf[..length], offset)?;
        right.read_exact_at(&mut right_buf[..length], offset)?;
        if left_buf[..length] != right_buf[..length] {
            return Ok(false);
        }
        offset += length as u64;
    }
    Ok(true)
}

/// Everything about a file that a write or a change of its permissions changes, except the ctime.
#[derive(PartialEq)]
struct State {
    size: i64,
    links: u16,
    mtime: Timespec,
    generation: u32,
    mode: u16,
    uid: u32,
    gid: u32,
    flags: u32,
    acl: bool,
    xattrs: sys::Xattrs,
}

impl State {
    fn read(fd: &OwnedFd) -> io::Result<State> {
        let raw = fd.as_raw_fd();
        let st = sys::fstat(raw)?;
        let generation = sys::gen_count(raw)?;
        if generation == 0 {
            return Err(unsupported("mapped for writing"));
        }
        Ok(State {
            size: st.st_size,
            links: st.st_nlink,
            mtime: sys::mtime_of(&st),
            generation,
            mode: st.st_mode,
            uid: st.st_uid,
            gid: st.st_gid,
            flags: st.st_flags,
            acl: sys::has_acl(raw)?,
            xattrs: sys::list_xattrs(raw)?,
        })
    }
}

/// Metadata of the replaced file that the replacement must carry.
pub struct Meta {
    mode: u32,
    uid: u32,
    gid: u32,
    flags: u32,
    times: sys::Times,
    xattrs: sys::Xattrs,
}

#[derive(Debug)]
/// Indicates that the requested native operation is unavailable.
pub struct Unsupported(pub &'static str);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Unsupported {}

/// Unsupported for std::error::Error.
pub fn unsupported(reason: &'static str) -> io::Error {
    io::Error::other(Unsupported(reason))
}

fn acl_check(fd: RawFd, reason: &'static str) -> io::Result<()> {
    match sys::has_acl(fd) {
        Ok(false) => Ok(()),
        Ok(true) => Err(unsupported(reason)),
        Err(_) => Err(unsupported("ACL cannot be read")),
    }
}

impl Meta {
    /// Reads the metadata of an open file, refusing files whose metadata a replacement cannot keep.
    pub fn read(fd: &OwnedFd, f: &File) -> io::Result<Meta> {
        let raw = fd.as_raw_fd();
        acl_check(raw, "has an ACL")?;
        let st = sys::fstat(raw)?;
        let xattrs = if f.ext_flags & sys::EF_NO_XATTRS != 0 {
            Vec::new()
        } else {
            sys::list_xattrs(raw)?
        };
        if xattrs
            .iter()
            .any(|(n, _)| n.as_c_str() == sys::XATTR_RESOURCE_FORK)
        {
            return Err(unsupported("has a resource fork"));
        }
        Ok(Meta {
            mode: st.st_mode as u32,
            uid: st.st_uid,
            gid: st.st_gid,
            flags: st.st_flags,
            times: sys::get_times(raw)?,
            xattrs,
        })
    }

    /// Applies this metadata to `fd`; `compressed` says whether the new file's data is compressed.
    /// This also removes the temporary file marker.
    pub fn apply(&self, fd: &OwnedFd, compressed: bool) -> io::Result<()> {
        #[cfg(test)]
        crate::faults::check(crate::faults::Point::Metadata)?;
        let raw = fd.as_raw_fd();
        acl_check(raw, "clone source has an ACL")?;
        sys::sync_xattrs(raw, &self.xattrs)?;
        let st = sys::fstat(raw)?;
        if st.st_uid != self.uid || st.st_gid != self.gid {
            sys::fchown(raw, self.uid, self.gid)?;
        }
        let compressed_flag = if compressed { libc::UF_COMPRESSED } else { 0 };
        let flags = (self.flags & !libc::UF_COMPRESSED) | compressed_flag;
        if st.st_flags != flags {
            sys::fchflags(raw, flags)?;
        }
        sys::fchmod(raw, self.mode)?;
        sys::set_times(raw, &self.times)?;
        // A successful setter does not prove that the filesystem retained every attribute.
        let actual = sys::fstat(raw)?;
        let times = sys::get_times(raw)?;
        if actual.st_mode as u32 != self.mode
            || actual.st_uid != self.uid
            || actual.st_gid != self.gid
            || actual.st_flags != flags
            || times.crtime != self.times.crtime
            || times.mtime != self.times.mtime
            || times.atime != self.times.atime
            || times.addedtime != self.times.addedtime
            || sys::has_acl(raw)?
            || sys::list_xattrs(raw)? != self.xattrs
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "replacement metadata did not read back identically",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct DirState {
    /// The modification time after the run's last change.
    last: Timespec,
    /// Something else changed the directory, or the run left a file in it.
    foreign: bool,
}

/// A filesystem operation that could not be completed safely.
#[derive(Debug)]
pub struct DirectoryOperationError {
    /// Name of the directory operation that failed.
    pub operation: &'static str,
    /// Path of the directory whose operation failed.
    pub path: PathBuf,
    /// Operating system error returned by the operation.
    pub error: io::Error,
}

impl std::fmt::Display for DirectoryOperationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} failed: {}: {}",
            self.operation,
            self.path.display(),
            self.error
        )
    }
}

/// Directories whose entries the run changed, and whether only the run changed them.
pub struct TouchedDirs {
    counter: AtomicU64,
    state: Mutex<HashMap<u32, DirState>>,
    failures: Mutex<Vec<DirectoryOperationError>>,
    /// Serializes the changes to one directory, so that each change of its modification time can
    /// be attributed to one operation.
    stripes: Vec<Mutex<()>>,
}

impl Default for TouchedDirs {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchedDirs {
    /// Track directory modifications and failures across concurrent replacements.
    pub fn new() -> Self {
        Self {
            counter: AtomicU64::new(0),
            state: Mutex::default(),
            failures: Mutex::default(),
            stripes: (0..256).map(|_| Mutex::new(())).collect(),
        }
    }

    fn modify<T>(&self, dir: &DirFd, op: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let _guard = self.stripes[dir.index as usize % self.stripes.len()]
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mtime = || match sys::fstat(dir.raw()) {
            Ok(stat) => Some(sys::mtime_of(&stat)),
            Err(error) => {
                self.record_failure(
                    "directory timestamp verification",
                    dir.dir.path.clone(),
                    error,
                );
                None
            }
        };
        let before = mtime();
        let res = op();
        let after = mtime();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let prev = state.get(&dir.index).copied();
        let expected = prev.map_or(dir.dir.mtime, |s| s.last);
        state.insert(
            dir.index,
            DirState {
                last: after.unwrap_or_default(),
                foreign: prev.is_some_and(|s| s.foreign)
                    || before != Some(expected)
                    || after.is_none(),
            },
        );
        res
    }

    fn keep_changed(&self, dir: &DirFd) {
        if let Some(s) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&dir.index)
        {
            s.foreign = true;
        }
    }

    fn record_failure(&self, operation: &'static str, path: PathBuf, error: io::Error) {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(DirectoryOperationError {
                operation,
                path,
                error,
            });
    }

    /// Restores directory times when only this run changed the directory.
    /// Reports failed cleanup and restoration operations to the caller.
    pub fn restore_checked(&self, dirs: &[Dir]) -> Vec<DirectoryOperationError> {
        let state = std::mem::take(&mut *self.state.lock().unwrap_or_else(|p| p.into_inner()));
        for (index, state) in state {
            if state.foreign {
                continue;
            }
            let path = dirs.get(index as usize).map_or_else(
                || PathBuf::from(format!("<directory index {index}>")),
                |dir| dir.path.clone(),
            );
            let dir = match DirFd::open(dirs, index, self) {
                Ok(dir) => dir,
                Err(error) => {
                    self.record_failure("directory reopening", path, error);
                    continue;
                }
            };
            match sys::fstat(dir.raw()) {
                Ok(stat) if sys::mtime_of(&stat) != state.last => continue,
                Ok(_) => {}
                Err(error) => {
                    self.record_failure("directory verification", path, error);
                    continue;
                }
            }
            if let Err(error) = dir.ensure_exclusive_writes() {
                self.record_failure("directory timestamp restoration", path, error);
                continue;
            }
            if let Err(error) = sys::set_mtime_fd(dir.raw(), dir.dir.mtime) {
                self.record_failure("directory timestamp restoration", path, error);
            }
        }
        std::mem::take(&mut *self.failures.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Restores directory times and prints any failures for callers without a report.
    pub fn restore(&self, dirs: &[Dir]) {
        for failure in self.restore_checked(dirs) {
            eprintln!("warning: {failure}");
        }
    }
}

#[cfg(test)]
#[path = "replace_tests.rs"]
pub(crate) mod tests;
