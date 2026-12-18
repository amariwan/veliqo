//! Parallel directory walk with `getattrlistbulk`, which returns the APFS clone attributes of all
//! entries of a directory in a few system calls instead of one `stat` plus one `getattrlist` per file.

use crate::sys::{self, EF_IS_PURGEABLE, EF_IS_SYNC_ROOT, SF_DATALESS, Timespec, VDIR, VREG};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
/// Directory handle and traversal state.
pub struct Dir {
    /// Path to the directory being traversed.
    pub path: PathBuf,
    /// Device identifier for this directory.
    pub dev: u32,
    /// Inode number for this directory.
    pub ino: u64,
    /// Last observed modification time.
    pub mtime: Timespec,
}

/// A regular file that the tool may replace.
#[derive(Debug, Clone)]
pub struct File {
    /// Index of the containing directory in the scan.
    pub dir: u32,
    /// File name within the directory identified by `dir`.
    pub name: Box<std::ffi::OsStr>,
    /// Device identifier for the file.
    pub dev: u32,
    /// Inode number for the file.
    pub ino: u64,
    /// File size in bytes.
    pub size: u64,
    /// Allocated bytes reported by the filesystem.
    pub alloc: u64,
    /// Native clone identifier reported by APFS.
    pub clone_id: u64,
    /// Extended filesystem flags describing block sharing.
    pub ext_flags: u64,
    /// Native file flags.
    pub flags: u32,
    /// Last observed inode change time.
    pub ctime: Timespec,
    /// Last observed modification time.
    pub mtime: Timespec,
    /// Last observed access time.
    pub atime: Timespec,
    /// Filesystem or index generation used to detect stale observations.
    pub generation: u32,
}

impl File {
    /// Return whether the file has the native compression flag set.
    pub fn is_compressed(&self) -> bool {
        self.flags & libc::UF_COMPRESSED != 0
    }

    /// Return whether the file shares all of its allocated blocks.
    pub fn is_pure_clone(&self) -> bool {
        self.ext_flags & sys::EF_SHARES_ALL_BLOCKS != 0
    }

    /// Return whether the filesystem reports that the file may share blocks.
    pub fn may_share_blocks(&self) -> bool {
        self.ext_flags & (sys::EF_MAY_SHARE_BLOCKS | sys::EF_SHARES_ALL_BLOCKS) != 0
    }
}

#[derive(Debug, Clone)]
/// A collection of discovered files and scan statistics.
pub struct Scan {
    /// Number of directories observed.
    pub dirs: Vec<Dir>,
    /// Number of files observed.
    pub files: Vec<File>,
}

impl Scan {
    /// The path of `f`, or an empty path when the scan has no such directory.
    ///
    /// An empty path makes callers that open it fail instead of touching an
    /// unrelated file, so a hand-built scan cannot redirect operations.
    pub fn path(&self, f: &File) -> PathBuf {
        self.dirs
            .get(f.dir as usize)
            .map_or_else(PathBuf::new, |dir| dir.path.join(&*f.name))
    }
}

#[derive(Default, Debug)]
/// Counters collected during filesystem discovery.
pub struct ScanStats {
    /// Number of directories observed.
    pub dirs: AtomicU64,
    /// Number of regular files observed.
    pub regular_files: AtomicU64,
    /// Sum of logical file lengths, in bytes.
    pub logical_bytes: AtomicU64,
    /// Allocated bytes reported by the filesystem; shared blocks may be counted more than once.
    pub allocated_bytes: AtomicU64,
    /// Observed logical bytes in unshared extents.
    pub unshared_bytes: AtomicU64,
    /// Number of files excluded from the scan result.
    pub skipped_files: AtomicU64,
    /// Number of files skipped because they were open for writing.
    pub skipped_open: AtomicU64,
    /// Number of directories that could not be read.
    pub unreadable_dirs: AtomicU64,
}

/// Flags that make a file unsafe or pointless to replace.
const BLOCKING_FLAGS: u32 = libc::UF_IMMUTABLE
    | libc::UF_APPEND
    | libc::SF_IMMUTABLE
    | libc::SF_APPEND
    | 0x0008_0000 // SF_RESTRICTED
    | 0x0010_0000 // SF_NOUNLINK
    | 0x0000_0080 // UF_DATAVAULT
    | 0x0000_0040 // UF_TRACKED: document IDs follow the inode
    | SF_DATALESS;

/// Options data used by the scan subsystem.
pub struct Options<'a> {
    /// Path patterns excluded from discovery.
    pub exclude: &'a [OsString],
    /// Device and inode pairs observed open for writing.
    pub open_for_writing: &'a HashSet<(u32, u64)>,
    /// Smaller files are counted in the stats but not added to the scan result.
    pub min_size: u64,
    /// Retained for compatibility. Scanning is always read-only.
    pub dry_run: bool,
}

struct Shared<'a> {
    opts: &'a Options<'a>,
    uid: u32,
    /// `(dev, ino)` of the directories walked so far, which overlapping paths would walk again.
    walked: Mutex<HashSet<(u32, u64)>>,
    dirs: Mutex<Vec<Dir>>,
    files: Mutex<Vec<File>>,
    stats: &'a ScanStats,
}

/// Walks `roots` and updates `stats` during the walk.
pub fn scan(roots: &[PathBuf], opts: &Options, stats: &ScanStats) -> Scan {
    let shared = Shared {
        opts,
        uid: unsafe { libc::geteuid() },
        walked: Mutex::new(HashSet::new()),
        dirs: Mutex::new(Vec::new()),
        files: Mutex::new(Vec::new()),
        stats,
    };
    let (directories, selected) = scan_roots(roots, stats);
    // Walk full directories first. Selected files in a directory already walked are included.
    rayon::scope(|s| {
        for root in directories {
            match in_sync_root(&root) {
                Ok(false) => {}
                Ok(true) => {
                    continue;
                }
                Err(_) => {
                    stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
            let shared = &shared;
            s.spawn(move |s| walk(s, shared, root, None, None));
        }
    });
    rayon::scope(|s| {
        for (parent, names) in &selected {
            match in_sync_root(parent) {
                Ok(false) => {}
                Ok(true) => continue,
                Err(_) => {
                    stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
            let shared = &shared;
            s.spawn(move |s| walk(s, shared, parent.clone(), None, Some(names)));
        }
    });
    let mut dirs = shared.dirs.into_inner().unwrap_or_else(|p| p.into_inner());
    let mut files = shared.files.into_inner().unwrap_or_else(|p| p.into_inner());
    // Give directories stable indices sorted by path, so output order is deterministic.
    let mut order: Vec<u32> = (0..dirs.len() as u32).collect();
    order.sort_by(|&a, &b| dirs[a as usize].path.cmp(&dirs[b as usize].path));
    let mut new_index = vec![0u32; dirs.len()];
    for (new, &old) in order.iter().enumerate() {
        if let Some(slot) = new_index.get_mut(old as usize) {
            *slot = new as u32;
        }
    }
    for f in &mut files {
        if let Some(&mapped) = new_index.get(f.dir as usize) {
            f.dir = mapped;
        }
    }
    let mut taken: Vec<Option<Dir>> = dirs.drain(..).map(Some).collect();
    let mut sorted_dirs = Vec::with_capacity(order.len());
    for i in order {
        if let Some(dir) = taken.get_mut(i as usize).and_then(Option::take) {
            sorted_dirs.push(dir);
        }
    }
    files.sort_by(|a, b| (a.dir, &a.name).cmp(&(b.dir, &b.name)));
    Scan {
        dirs: sorted_dirs,
        files,
    }
}

/// Separate explicit files from directory roots without following a final symlink.
fn scan_roots(
    roots: &[PathBuf],
    stats: &ScanStats,
) -> (Vec<PathBuf>, HashMap<PathBuf, HashSet<OsString>>) {
    let mut directories = Vec::new();
    let mut files: HashMap<PathBuf, HashSet<OsString>> = HashMap::new();
    for root in roots {
        let metadata = match std::fs::symlink_metadata(root) {
            Ok(metadata) => metadata,
            Err(_) => {
                stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        if metadata.is_dir() {
            match std::fs::canonicalize(root) {
                Ok(path) => directories.push(path),
                Err(_) => {
                    stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
                }
            }
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let Some(name) = root.file_name() else {
            stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let parent = root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        match std::fs::canonicalize(parent) {
            Ok(parent) => {
                files.entry(parent).or_default().insert(name.to_owned());
            }
            Err(_) => {
                stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    (directories, files)
}

/// Whether `path` or one of its ancestors is a sync root.
fn in_sync_root(path: &std::path::Path) -> std::io::Result<bool> {
    for p in path.ancestors() {
        if sys::ext_flags(p)? & EF_IS_SYNC_ROOT != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Walks the directory `path`; `parent_dev` is the device of the parent directory, if any.
fn walk<'s>(
    s: &rayon::Scope<'s>,
    shared: &'s Shared<'s>,
    path: PathBuf,
    parent_dev: Option<u32>,
    selected: Option<&HashSet<OsString>>,
) {
    // Explicit roots are subject to the same protection as discovered directories.
    if veliqo_policy::protection::directory(&path) {
        return;
    }
    let fd = match sys::open(
        &path,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY,
    ) {
        Ok(fd) => fd,
        Err(_) => {
            shared.stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let Ok(st) = sys::fstat(fd.as_raw_fd()) else {
        shared.stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let dev = st.st_dev as u32;
    if parent_dev.is_some_and(|parent| parent != dev) {
        return;
    }
    let already_walked = {
        let mut walked = shared.walked.lock().unwrap_or_else(|p| p.into_inner());
        !walked.insert((dev, st.st_ino))
    };
    if already_walked {
        return;
    }
    let mtime = sys::mtime_of(&st);
    shared.stats.dirs.fetch_add(1, Ordering::Relaxed);
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    let stats = shared.stats;
    let mut buf = vec![0u8; 128 * 1024];
    let res = {
        sys::list_dir(fd.as_raw_fd(), &mut buf, |e| {
            if selected.is_some_and(|names| !names.contains(e.name)) {
                return;
            }
            if e.error != 0 {
                return;
            }
            if e.objtype == VDIR {
                if selected.is_none()
                    && e.dev == dev
                    && e.ext_flags & EF_IS_SYNC_ROOT == 0
                    && !veliqo_policy::protection::directory_name(e.name)
                    && !shared.opts.exclude.iter().any(|x| x.as_os_str() == e.name)
                {
                    subdirs.push(path.join(e.name));
                }
                return;
            }
            if e.objtype != VREG {
                return;
            }
            let excluded = shared.opts.exclude.iter().any(|x| x.as_os_str() == e.name);
            stats.regular_files.fetch_add(1, Ordering::Relaxed);
            stats.logical_bytes.fetch_add(e.size, Ordering::Relaxed);
            stats.allocated_bytes.fetch_add(e.alloc, Ordering::Relaxed);
            if e.ext_flags & (sys::EF_MAY_SHARE_BLOCKS | sys::EF_SHARES_ALL_BLOCKS) == 0 {
                stats.unshared_bytes.fetch_add(e.alloc, Ordering::Relaxed);
            }
            // An uncompressed file of one block cannot get smaller. Compressed files are kept in the
            // scan result as clone sources.
            if e.size < shared.opts.min_size
                || (e.alloc <= sys::BLOCK_SIZE && e.flags & libc::UF_COMPRESSED == 0)
            {
                return;
            }
            if e.nlink != 1
                || e.uid != shared.uid
                || e.flags & BLOCKING_FLAGS != 0
                || e.ext_flags & EF_IS_PURGEABLE != 0
                || excluded
                || veliqo_policy::protection::file_name(e.name)
            {
                stats.skipped_files.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // The generation count is 0 while a process has the file mapped for writing.
            if e.generation == 0 || shared.opts.open_for_writing.contains(&(e.dev, e.ino)) {
                stats.skipped_open.fetch_add(1, Ordering::Relaxed);
                return;
            }
            files.push(File {
                dir: 0,
                name: e.name.into(),
                dev: e.dev,
                ino: e.ino,
                size: e.size,
                alloc: e.alloc,
                clone_id: e.clone_id,
                ext_flags: e.ext_flags,
                flags: e.flags,
                ctime: e.ctime,
                mtime: e.mtime,
                atime: e.atime,
                generation: e.generation,
            });
        })
    };
    drop(fd);
    if res.is_err() {
        shared.stats.unreadable_dirs.fetch_add(1, Ordering::Relaxed);
    }
    if !files.is_empty() {
        let index = {
            let mut dirs = shared.dirs.lock().unwrap_or_else(|p| p.into_inner());
            dirs.push(Dir {
                path: path.clone(),
                dev,
                ino: st.st_ino,
                mtime,
            });
            (dirs.len() - 1) as u32
        };
        for f in &mut files {
            f.dir = index;
        }
        shared
            .files
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .append(&mut files);
    }
    for sub in subdirs {
        s.spawn(move |s| walk(s, shared, sub, Some(dev), None));
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
