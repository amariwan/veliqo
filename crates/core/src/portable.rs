//! Portable, read-only discovery and content planning.
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use veliqo_domain::ResourceSnapshot;
use veliqo_domain::filesystem::{FileId, FileStamp, FilesystemBackend};
use veliqo_domain::fingerprint::{ContentHashCache, FileFingerprint, TreeCache, TreeEntry};

// For small files the index lookup and identity check cost more than hashing.
// They still participate in normal content matching.
pub(crate) const CACHE_MIN_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
/// A discovered file and its observed filesystem metadata.
pub struct FileEntry {
    /// Path found during discovery.
    pub path: PathBuf,
    /// Identity and metadata observed during scanning.
    pub stamp: FileStamp,
}

#[derive(Debug, Default, Clone)]
/// A collection of discovered files and scan statistics.
pub struct Scan {
    /// Number of files observed.
    pub files: Vec<FileEntry>,
    /// Number of directories visited.
    pub directories: u64,
    /// Number of regular files discovered.
    pub regular_files: u64,
    /// Sum of logical file lengths, in bytes.
    pub logical_bytes: u64,
    /// Number of entries that could not be read.
    pub unreadable: u64,
}

/// Observe allocation once per identity among eligible files. Shared logical
/// ranges can occur in multiple files and in snapshots. They cannot be used
/// to infer exclusive allocation or reclaimed volume space.
pub fn observe_storage(
    files: &[FileEntry],
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
) -> crate::ScanSummary {
    let mut result = crate::ScanSummary {
        shared_logical_bytes: Some(0),
        backing_extent_bytes: Some(0),
        ..Default::default()
    };
    let mut visited = HashSet::new();
    for entry in files {
        if let Some(id) = entry.stamp.id
            && !visited.insert(id)
        {
            continue;
        }
        let observation = (|| {
            if cancelled() || entry.stamp.id.is_none() {
                return None;
            }
            let file = backend.open_read(&entry.path).ok()?;
            if backend.stamp_file(&file).ok()? != entry.stamp {
                return None;
            }
            let usage = backend.storage_usage(&file).ok()?;
            if backend.stamp_file(&file).ok()? != entry.stamp
                || backend.stamp_path(&entry.path).ok()? != entry.stamp
            {
                return None;
            }
            Some(usage)
        })();
        if let Some(usage) = observation {
            if let Some(bytes) = usage.allocated_bytes {
                result.allocated_bytes = result.allocated_bytes.saturating_add(bytes);
                result.storage_observed_files += 1;
            } else {
                result.storage_unknown_files += 1;
            }
            result.shared_logical_bytes = result.shared_logical_bytes.and_then(|total| {
                usage
                    .shared_logical_bytes
                    .and_then(|bytes| total.checked_add(bytes))
            });
            result.backing_extent_bytes = result.backing_extent_bytes.and_then(|total| {
                usage
                    .backing_extent_bytes
                    .and_then(|bytes| total.checked_add(bytes))
            });
        } else {
            result.storage_unknown_files += 1;
            result.shared_logical_bytes = None;
            result.backing_extent_bytes = None;
        }
    }
    result
}

#[derive(Debug, Default, Clone)]
/// A proposed set of operations before filesystem execution.
pub struct Plan {
    /// Each group contains indices into Scan::files with equal content.
    pub groups: Vec<Vec<usize>>,
    /// Number of files that could not be hashed.
    pub hash_errors: u64,
    /// Number of cache operations that failed.
    pub cache_errors: u64,
}

/// Identity used to avoid walking the same directory twice.
#[cfg(unix)]
type VisitKey = (u64, u64);
#[cfg(not(unix))]
type VisitKey = PathBuf;

fn visit_key(path: &Path, metadata: &fs::Metadata) -> VisitKey {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        (metadata.dev(), metadata.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        path.to_path_buf()
    }
}

/// Discover eligible files under the requested roots.
pub fn scan(
    roots: &[PathBuf],
    excludes: &[OsString],
    min_size: u64,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
) -> Scan {
    scan_with_tree(roots, excludes, min_size, backend, cancelled, None)
}

/// Rows recorded per batch. Large batches keep the hot B-tree pages in one
/// transaction instead of flushing them again at every commit.
const TREE_BATCH: usize = 16 * 1024;

/// Buffers tree observations so each batch is one database write.
struct Recorder<'a> {
    tree: &'a dyn TreeCache,
    batch: Vec<(PathBuf, TreeEntry)>,
    failed: bool,
}

impl Recorder<'_> {
    fn push(&mut self, path: &Path, entry: TreeEntry) {
        if self.failed {
            return;
        }
        self.batch.push((path.to_path_buf(), entry));
        if self.batch.len() >= TREE_BATCH {
            self.flush();
        }
    }

    /// A failed write leaves an incomplete tree, which cannot be reused.
    fn flush(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        if self.tree.record_many(&self.batch).is_err() {
            self.failed = true;
            self.tree.invalidate();
        }
        self.batch.clear();
    }
}

/// Scans like [`scan`], consulting a durable tree when it is trusted.
///
/// A trusted tree lets an unchanged directory be streamed from the index
/// instead of being read and statted again, and lets unchanged files keep
/// their recorded stamps. Observations are written back in bounded batches.
/// Cached stamps are hints: every planned mutation still revalidates identity
/// and content through the backend.
pub fn scan_with_tree(
    roots: &[PathBuf],
    excludes: &[OsString],
    min_size: u64,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    tree: Option<&dyn TreeCache>,
) -> Scan {
    let mut result = Scan::default();
    // Directory entries carry the type the directory listing already knows,
    // so unchanged files need no stat at all.
    let mut pending: Vec<(PathBuf, Option<fs::FileType>)> = Vec::new();
    let mut visited = HashSet::new();
    let mut explicit_files = HashSet::new();
    let mut visited_explicit_files = HashSet::new();
    let mut recorder = tree.map(|tree| Recorder {
        tree,
        batch: Vec::with_capacity(TREE_BATCH),
        failed: false,
    });
    let mut interrupted = false;
    for root in roots {
        let is_file = match fs::symlink_metadata(root) {
            Ok(meta) if backend.is_link(&meta) => continue,
            Ok(meta) => meta.is_file(),
            Err(_) => {
                result.unreadable += 1;
                continue;
            }
        };
        match fs::canonicalize(root) {
            Ok(path) => {
                if (is_file && veliqo_policy::protection::file(&path))
                    || (!is_file && veliqo_policy::protection::directory(&path))
                {
                    continue;
                }
                if is_file {
                    explicit_files.insert(path.clone());
                }
                pending.push((path, None));
            }
            Err(_) => result.unreadable += 1,
        }
    }
    while let Some((path, hint)) = pending.pop() {
        if cancelled() {
            interrupted = true;
            break;
        }
        match hint {
            Some(kind) if kind.is_symlink() => continue,
            Some(kind) if !kind.is_dir() && !kind.is_file() => continue,
            _ => {}
        }
        // Directories still need their metadata for cycle detection, and
        // entries without a listing hint must be inspected.
        let metadata = match (&hint, &path) {
            (Some(kind), _) if kind.is_file() => None,
            _ => match fs::symlink_metadata(&path) {
                Ok(meta) if !backend.is_link(&meta) => Some(meta),
                Ok(_) => continue,
                Err(_) => {
                    result.unreadable += 1;
                    continue;
                }
            },
        };
        if metadata.as_ref().is_some_and(fs::Metadata::is_dir) {
            let metadata = metadata.expect("checked above");
            if path
                .file_name()
                .is_some_and(veliqo_policy::protection::directory_name)
            {
                continue;
            }
            // Only directories can recurse or form cycles. Keying by identity
            // avoids allocating a PathBuf per visited entry.
            if !visited.insert(visit_key(&path, &metadata)) {
                continue;
            }
            result.directories += 1;
            let stamp = backend.stamp(&metadata);
            if let Some(recorder) = recorder.as_mut() {
                recorder.push(&path, TreeEntry::directory(stamp.clone()));
            }
            // An unchanged directory can be taken from the index wholesale.
            if let (Some(tree), Some(id)) = (tree, stamp.id)
                && tree.trusted()
                && let Ok(Some(entry)) = tree.lookup(&path)
                && entry.directory
                && entry.stamp.id == Some(id)
                && entry.stamp.length == stamp.length
                && entry.stamp.modified == stamp.modified
                && entry.stamp.change == stamp.change
                && visit_cached(tree, &path, excludes, min_size, &mut result, &mut visited)
                    .unwrap_or(false)
            {
                continue;
            }
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry)
                                if !excludes.iter().any(|name| *name == entry.file_name()) =>
                            {
                                pending.push((entry.path(), entry.file_type().ok()))
                            }
                            Ok(_) => {}
                            Err(_) => result.unreadable += 1,
                        }
                    }
                }
                Err(_) => result.unreadable += 1,
            }
        } else if metadata.as_ref().is_some_and(fs::Metadata::is_file)
            || matches!(hint, Some(kind) if kind.is_file())
        {
            if path
                .file_name()
                .is_none_or(veliqo_policy::protection::file_name)
            {
                continue;
            }
            // Directory traversal is already deduplicated by identity. Only
            // explicit file roots can also appear through a directory root.
            if explicit_files.contains(&path) && !visited_explicit_files.insert(path.clone()) {
                continue;
            }
            let cached = tree.and_then(|tree| {
                if !tree.trusted() {
                    return None;
                }
                tree.lookup(&path)
                    .ok()
                    .flatten()
                    .filter(|entry| !entry.directory && entry.stamp.id.is_some())
                    .map(|entry| entry.stamp)
            });
            let (stamp, fresh) = match cached {
                Some(stamp) => (stamp, false),
                None => match backend.stamp_path(&path) {
                    Ok(stamp) => (stamp, true),
                    Err(_) => {
                        result.unreadable += 1;
                        continue;
                    }
                },
            };
            result.regular_files += 1;
            result.logical_bytes = result.logical_bytes.saturating_add(stamp.length);
            // Unchanged entries keep their row; rewriting them every scan
            // would grow the WAL for no benefit.
            if fresh && let Some(recorder) = recorder.as_mut() {
                recorder.push(&path, TreeEntry::file(stamp.clone()));
            }
            if stamp.length >= min_size {
                result.files.push(FileEntry { path, stamp });
            }
        }
    }
    if let Some(recorder) = recorder.as_mut() {
        recorder.flush();
        if interrupted || result.unreadable > 0 || recorder.tree.flush().is_err() {
            recorder.tree.invalidate();
        }
    }
    result.files.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

/// Streams a trusted, unchanged directory from the tree.
///
/// Returns `false` (rolling every partial observation back) when the cached
/// entries are incomplete or unusable, so the caller walks the directory.
fn visit_cached(
    tree: &dyn TreeCache,
    directory: &Path,
    excludes: &[OsString],
    min_size: u64,
    result: &mut Scan,
    visited: &mut HashSet<VisitKey>,
) -> std::io::Result<bool> {
    // A dirty descendant means a cached listing cannot be complete.
    if tree.has_dirty_below(directory)? {
        return Ok(false);
    }
    let files_before = result.files.len();
    let directories_before = result.directories;
    let regular_before = result.regular_files;
    let bytes_before = result.logical_bytes;
    let mut inserted: Vec<VisitKey> = Vec::new();
    let mut usable = true;
    let completed = tree.visit_subtree(directory, &mut |path, entry| {
        if path == directory || !path.starts_with(directory) {
            usable = false;
            return false;
        }
        // A tree can contain entries recorded under a different exclusion
        // policy. Apply the current policy to every ancestor as a walk would.
        if path
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != directory)
            .any(|parent| {
                parent.file_name().is_some_and(|name| {
                    excludes.iter().any(|exclude| exclude == name)
                        || veliqo_policy::protection::directory_name(name)
                })
            })
        {
            return true;
        }
        if path
            .file_name()
            .is_some_and(|name| excludes.iter().any(|exclude| exclude == name))
        {
            return true;
        }
        let Some(id) = entry.stamp.id else {
            usable = false;
            return false;
        };
        if entry.directory {
            if path
                .file_name()
                .is_some_and(veliqo_policy::protection::directory_name)
            {
                return true;
            }
            let key = visit_key_from_id(id, &path);
            #[cfg(unix)]
            let visited_key = key;
            #[cfg(not(unix))]
            let visited_key = key.clone();
            if !visited.insert(visited_key) {
                return true;
            }
            inserted.push(key);
            result.directories += 1;
        } else {
            if path
                .file_name()
                .is_none_or(veliqo_policy::protection::file_name)
            {
                return true;
            }
            result.regular_files += 1;
            result.logical_bytes = result.logical_bytes.saturating_add(entry.stamp.length);
            if entry.stamp.length >= min_size {
                result.files.push(FileEntry {
                    path,
                    stamp: entry.stamp.clone(),
                });
            }
        }
        true
    });
    if matches!(completed, Ok(true)) && usable {
        return Ok(true);
    }
    result.files.truncate(files_before);
    result.directories = directories_before;
    result.regular_files = regular_before;
    result.logical_bytes = bytes_before;
    for key in inserted {
        visited.remove(&key);
    }
    completed.map(|_| false)
}

fn visit_key_from_id(id: FileId, path: &Path) -> VisitKey {
    #[cfg(unix)]
    {
        let _ = path;
        (id.volume, id.file as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = id;
        path.to_path_buf()
    }
}

/// Reusable read buffer size per hashing worker.
pub const HASH_BUFFER_BYTES: usize = veliqo_domain::optimization::MIN_HASH_MEMORY_BYTES as usize;
/// Sample only larger files, where three small reads can avoid a full scan.
const SAMPLE_MIN_BYTES: u64 = 256 * 1024;
const SAMPLE_BYTES: usize = 4096;

/// Number of logical CPUs available to the process.
pub fn available_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// Bounded worker count for hashing, reduced under low-power or thermal pressure.
///
/// `requested` is clamped to the available parallelism; the result never exceeds
/// the number of candidates.
pub fn adaptive_workers(
    requested: Option<usize>,
    snapshot: &ResourceSnapshot,
    candidates: usize,
) -> usize {
    let available = snapshot
        .parallelism
        .filter(|n| *n > 0)
        .unwrap_or_else(available_workers);
    let mut desired = requested.unwrap_or(available).clamp(1, available);
    if snapshot.low_power_mode == Some(true) {
        desired = (desired / 2).max(1);
    }
    match snapshot.thermal_level.as_deref() {
        Some("serious") => desired = (desired / 2).max(1),
        Some("critical") => desired = 1,
        _ => {}
    }
    // Under load, keep at least one CPU of headroom for the rest of the system.
    if let Some(load) = snapshot.load_average.filter(|l| l.is_finite() && *l >= 0.0)
        && load >= 1.0
    {
        let headroom = ((available as f64 - load).floor() as usize).max(1);
        desired = desired.min(headroom);
    }
    // Reserve a working set per worker so a small machine does not thrash.
    if let Some(memory) = snapshot.available_memory_bytes {
        const WORKER_WORKING_SET: u64 = 8 * 1024 * 1024;
        let by_memory = (memory / WORKER_WORKING_SET).max(1) as usize;
        desired = desired.min(by_memory);
    }
    desired.min(candidates.max(1))
}

fn hash_with_buffer(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    buffer: &mut [u8],
    sample: bool,
    budget: Option<&crate::budget::Budget>,
) -> io::Result<[u8; 32]> {
    let meta = fs::symlink_metadata(&entry.path)?;
    if backend.is_link(&meta)
        || !meta.is_file()
        || backend.stamp_path_with_metadata(&entry.path, &meta)? != entry.stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed before hashing",
        ));
    }
    // Native backends validate the open and can derive the stamp from the
    // same metadata. Avoid repeating descriptor lookups for every sample.
    let (mut file, opened) = backend.open_read_stamped(&entry.path)?;
    if opened != entry.stamp {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed while opening",
        ));
    }
    let mut hasher = blake3::Hasher::new();
    if sample {
        let length = entry.stamp.length;
        let width = SAMPLE_BYTES.min(buffer.len()).min(length as usize);
        for offset in [0, (length - width as u64) / 2, length - width as u64] {
            if cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            file.seek(SeekFrom::Start(offset))?;
            {
                let _read = budget.map(|b| b.reserve_read(cancelled)).transpose()?;
                file.read_exact(&mut buffer[..width])?;
            }
            hasher.update(&buffer[..width]);
        }
    } else {
        loop {
            if cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let count = {
                let _read = budget.map(|b| b.reserve_read(cancelled)).transpose()?;
                file.read(buffer)?
            };
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
    }
    if backend.stamp_file(&file)? != entry.stamp {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed while hashing",
        ));
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Hash a scanned file using the same descriptor and identity checks as the
/// ordinary planner. The caller may reuse the buffer across files.
pub fn hash_file(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    buffer: &mut [u8],
) -> io::Result<[u8; 32]> {
    if buffer.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty hash buffer",
        ));
    }
    let digest = hash_with_buffer(entry, backend, cancelled, buffer, false, None)?;
    if !identity_unchanged(entry, backend)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file path changed while hashing",
        ));
    }
    Ok(digest)
}

/// Hash one file with a buffer and read operations admitted by a shared budget.
pub fn hash_file_budgeted(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    budget: &crate::budget::Budget,
) -> io::Result<[u8; 32]> {
    let _memory = budget.reserve_memory(HASH_BUFFER_BYTES as u64, cancelled)?;
    let mut buffer = vec![0; HASH_BUFFER_BYTES];
    let digest = hash_with_buffer(entry, backend, cancelled, &mut buffer, false, Some(budget))?;
    if !identity_unchanged(entry, backend)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file path changed while hashing",
        ));
    }
    Ok(digest)
}

/// Hashes `indices` with at most `workers` threads, returning `(index, digest)`
/// pairs sorted by index and the number of hashing errors.
fn hash_indices(
    files: &[FileEntry],
    indices: &[usize],
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
    sample: bool,
    budget: &crate::budget::Budget,
) -> (Vec<(usize, [u8; 32])>, u64) {
    if indices.is_empty() {
        return (Vec::new(), 0);
    }
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    // Bound admitted buffers and simultaneous reads independently.
    const MAX_WORKERS: usize = 128;
    let buffer_slots =
        (budget.memory_limit() / HASH_BUFFER_BYTES as u64).clamp(1, MAX_WORKERS as u64) as usize;
    let workers = workers.clamp(1, indices.len().clamp(1, buffer_slots));
    if workers == 1 {
        let Ok(_memory) = budget.reserve_memory(HASH_BUFFER_BYTES as u64, cancelled) else {
            return (Vec::new(), 0);
        };
        let mut buffer = vec![0; HASH_BUFFER_BYTES];
        let mut digests = Vec::new();
        let mut errors = 0;
        for &index in indices {
            if cancelled() {
                break;
            }
            match hash_with_buffer(
                &files[index],
                backend,
                cancelled,
                &mut buffer,
                sample,
                Some(budget),
            ) {
                Ok(digest) => digests.push((index, digest)),
                Err(_) => errors += 1,
            }
        }
        return (digests, errors);
    }
    let next = AtomicUsize::new(0);
    let errors = AtomicU64::new(0);
    let collected = Mutex::new(Vec::with_capacity(indices.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let Ok(_memory) = budget.reserve_memory(HASH_BUFFER_BYTES as u64, cancelled) else {
                    return;
                };
                // Each worker owns one buffer and one result vector for its whole
                // lifetime, so hashing never contends on a shared lock.
                let mut buffer = vec![0; HASH_BUFFER_BYTES];
                let mut digests = Vec::new();
                loop {
                    let position = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&index) = indices.get(position) else {
                        break;
                    };
                    if cancelled() {
                        break;
                    }
                    match hash_with_buffer(
                        &files[index],
                        backend,
                        cancelled,
                        &mut buffer,
                        sample,
                        Some(budget),
                    ) {
                        Ok(digest) => digests.push((index, digest)),
                        Err(_) => {
                            errors.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                if !digests.is_empty() {
                    collected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend(digests);
                }
            });
        }
    });
    let mut digests = collected.into_inner().unwrap_or_else(|e| e.into_inner());
    digests.sort_by_key(|(index, _)| *index);
    (digests, errors.into_inner())
}

/// Keeps the first entry per file identity. Entries without an identity are
/// kept, since only an identity can prove that two paths are the same inode.
fn unique_by_file_id(files: &[FileEntry], candidates: Vec<usize>) -> Vec<usize> {
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|&index| match files[index].stamp.id {
            Some(id) => seen.insert(id),
            None => true,
        })
        .collect()
}

/// Return the distinct file identities whose sizes occur more than once.
/// These are the only files for which a content hash can form a group.
fn content_candidates(scan: &Scan) -> Vec<usize> {
    let mut by_size = BTreeMap::<u64, Vec<usize>>::new();
    for (index, file) in scan.files.iter().enumerate() {
        by_size.entry(file.stamp.length).or_default().push(index);
    }
    let candidates = by_size
        .into_values()
        .filter(|group| group.len() > 1)
        .flatten()
        .collect();
    unique_by_file_id(&scan.files, candidates)
}

/// Plans duplicate groups using at most `workers` hashing threads.
///
/// The result is deterministic and independent of the worker count.
pub fn plan_bounded(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
) -> Plan {
    plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing::new(workers, true),
        None,
        None,
    )
}

/// Plans with a durable content-hash cache: unchanged files are grouped from
/// cached digests instead of being read again.
///
/// A cache hit is revalidated against the file's current identity first. The
/// cache never authorizes mutation; it only avoids hashing.
pub fn plan_bounded_cached(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
    cache: Option<&dyn ContentHashCache>,
) -> Plan {
    plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing::new(workers, true),
        cache,
        None,
    )
}

/// Plan using full-hash hints aligned with `scan.files`. Hints are revalidated
/// against live identities and never authorize mutations.
pub fn plan_bounded_with_hints(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
    cache: Option<&dyn ContentHashCache>,
    hints: &[Option<[u8; 32]>],
) -> Plan {
    let hints = (hints.len() == scan.files.len()).then_some(hints);
    plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing::new(workers, true),
        cache,
        hints.map(Hints::Aligned),
    )
}

type CandidateHints = Vec<Option<[u8; 32]>>;
type HintProvider<'a> = dyn Fn(&[usize]) -> Option<CandidateHints> + 'a;

enum Hints<'a> {
    Aligned(&'a [Option<[u8; 32]>]),
    Candidates(&'a HintProvider<'a>),
}

#[derive(Clone, Copy)]
struct Hashing<'a> {
    workers: usize,
    sample: bool,
    budget: Option<&'a crate::budget::Budget>,
}

impl Hashing<'_> {
    fn new(workers: usize, sample: bool) -> Self {
        Self {
            workers,
            sample,
            budget: None,
        }
    }
}

/// Request stored hints only for the distinct files that can form a group.
/// The returned hints must follow the supplied index order. Invalid lengths
/// are ignored. All hits are still checked against live identities.
pub fn plan_bounded_with_hint_provider(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
    cache: Option<&dyn ContentHashCache>,
    provider: &impl Fn(&[usize]) -> Option<Vec<Option<[u8; 32]>>>,
) -> Plan {
    plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing::new(workers, true),
        cache,
        Some(Hints::Candidates(provider)),
    )
}

/// Plan with a caller supplied budget for hashing buffers and reads.
/// The budget must admit at least one [`HASH_BUFFER_BYTES`] buffer.
pub fn plan_bounded_with_hint_provider_and_budget(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
    cache: Option<&dyn ContentHashCache>,
    provider: &impl Fn(&[usize]) -> Option<Vec<Option<[u8; 32]>>>,
    budget: &crate::budget::Budget,
) -> io::Result<Plan> {
    if budget.memory_limit() < HASH_BUFFER_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "hash budget is smaller than one buffer",
        ));
    }
    Ok(plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing {
            workers,
            sample: true,
            budget: Some(budget),
        },
        cache,
        Some(Hints::Candidates(provider)),
    ))
}

/// Full hashing baseline for measuring the candidate filter on the same dataset.
pub fn plan_full_hash_bounded(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    workers: usize,
) -> Plan {
    plan_with_filter(
        scan,
        backend,
        cancelled,
        Hashing::new(workers, false),
        None,
        None,
    )
}

/// Confirms that a file still has the identity observed by the scan.
///
/// A cached digest belongs to an identity; using it for a replaced file would
/// be wrong even though mutations revalidate later.
fn identity_unchanged(entry: &FileEntry, backend: &impl FilesystemBackend) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(&entry.path)?;
    if backend.is_link(&metadata) || !metadata.is_file() {
        return Ok(false);
    }
    Ok(backend.stamp_path_with_metadata(&entry.path, &metadata)? == entry.stamp)
}

/// Keys per batched cache lookup.
const LOOKUP_BATCH: usize = 4096;

/// Revalidates cached hits in parallel. Returns the valid ones in input order
/// and the number of files whose identity check failed with an error.
fn validate_cached(
    files: &[FileEntry],
    hits: &[(usize, Option<[u8; 32]>)],
    backend: &impl FilesystemBackend,
) -> (Vec<(usize, [u8; 32])>, u64) {
    let count = hits.iter().filter(|(_, digest)| digest.is_some()).count();
    if count == 0 {
        return (Vec::new(), 0);
    }
    let validate = |items: &[(usize, Option<[u8; 32]>)]| {
        let mut valid = Vec::new();
        let mut errors = 0;
        for &(index, digest) in items {
            let Some(digest) = digest else { continue };
            match identity_unchanged(&files[index], backend) {
                Ok(true) => valid.push((index, digest)),
                Ok(false) => {}
                Err(_) => errors += 1,
            }
        }
        (valid, errors)
    };
    // Metadata lookups are independent. Avoid per-entry threads and shared locks.
    let workers = available_workers().min(count.div_ceil(32)).max(1);
    if workers == 1 {
        return validate(hits);
    }
    let (mut valid, errors) = std::thread::scope(|scope| {
        let handles: Vec<_> = hits
            .chunks(hits.len().div_ceil(workers))
            .map(|items| scope.spawn(|| validate(items)))
            .collect();
        let mut valid = Vec::with_capacity(count);
        let mut errors = 0;
        for handle in handles {
            let (mut local, local_errors) =
                handle.join().expect("cache validation worker panicked");
            valid.append(&mut local);
            errors += local_errors;
        }
        (valid, errors)
    });
    valid.sort_unstable_by_key(|(index, _)| *index);
    (valid, errors)
}

fn plan_with_filter(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
    hashing: Hashing<'_>,
    cache: Option<&dyn ContentHashCache>,
    hints: Option<Hints<'_>>,
) -> Plan {
    let default_budget =
        crate::budget::Budget::new(8 * 1024 * 1024, 4).expect("nonzero constant resource limits");
    let budget = hashing.budget.unwrap_or(&default_budget);
    // Hard links of one inode already share their blocks; hashing or cloning
    // them again would be redundant work.
    let mut candidates = content_candidates(scan);
    let cache = cache.filter(|_| {
        candidates
            .iter()
            .any(|&index| scan.files[index].stamp.length >= CACHE_MIN_BYTES)
    });
    // Cached digests are full hashes, so they skip sampling entirely.
    let mut cached = Vec::new();
    let mut seen = Vec::new();
    let mut cache_errors = 0;
    let (plan_hints, candidate_hints) = match hints {
        Some(Hints::Aligned(hints)) => (Some(hints), None),
        Some(Hints::Candidates(provider)) if !candidates.is_empty() => (
            None,
            provider(&candidates).filter(|hints| hints.len() == candidates.len()),
        ),
        _ => (None, None),
    };
    if cache.is_some() || plan_hints.is_some() || candidate_hints.is_some() {
        let mut digests: Vec<Option<[u8; 32]>> = candidates
            .iter()
            .enumerate()
            .map(|(position, &index)| {
                candidate_hints
                    .as_ref()
                    .and_then(|hints| hints.get(position))
                    .or_else(|| plan_hints.and_then(|hints| hints.get(index)))
                    .copied()
                    .flatten()
            })
            .collect();
        if let Some(cache) = cache {
            // Look up only candidates for which the plan supplied no digest.
            let missing: Vec<_> = candidates
                .iter()
                .enumerate()
                .filter(|(position, _)| digests[*position].is_none())
                .filter(|&(_, &index)| scan.files[index].stamp.length >= CACHE_MIN_BYTES)
                .filter_map(|(position, &index)| {
                    FileFingerprint::from_stamp(&scan.files[index].stamp).map(|key| (position, key))
                })
                .collect();
            for chunk in missing.chunks(LOOKUP_BATCH) {
                let keys: Vec<_> = chunk.iter().map(|(_, key)| *key).collect();
                match cache.load_content_hash_many(&keys) {
                    Ok(values) if values.len() == chunk.len() => {
                        for ((position, _), digest) in chunk.iter().zip(values) {
                            digests[*position] = digest;
                        }
                    }
                    Ok(_) | Err(_) => cache_errors += 1,
                }
            }
        }
        let hits: Vec<(usize, Option<[u8; 32]>)> =
            candidates.iter().copied().zip(digests).collect();
        let (valid, errors) = validate_cached(&scan.files, &hits, backend);
        cache_errors += errors;
        let mut cached_indices: HashSet<usize> = HashSet::new();
        for (index, digest) in valid {
            // The digest is validated against the live stamp, so it is used even
            // when the stamp has no identity to key the cache with.
            if let Some(key) = FileFingerprint::from_stamp(&scan.files[index].stamp) {
                seen.push(key);
            }
            cached_indices.insert(index);
            cached.push((index, digest));
        }
        candidates.retain(|index| !cached_indices.contains(index));
    }
    let mut sample_errors = 0;
    if hashing.sample {
        // A fresh file can match a cached file of the same size. Hash it in
        // full even when it is the only uncached member of its size group.
        let cached_sizes: HashSet<_> = cached
            .iter()
            .map(|(index, _)| scan.files[*index].stamp.length)
            .collect();
        let (direct, uncached): (Vec<_>, Vec<_>) = candidates
            .into_iter()
            .partition(|&index| cached_sizes.contains(&scan.files[index].stamp.length));
        let (large, mut small): (Vec<_>, Vec<_>) = uncached
            .into_iter()
            .partition(|&index| scan.files[index].stamp.length >= SAMPLE_MIN_BYTES);
        let (samples, errors) = hash_indices(
            &scan.files,
            &large,
            backend,
            cancelled,
            hashing.workers,
            true,
            budget,
        );
        sample_errors = errors;
        let mut buckets = BTreeMap::<(u64, [u8; 32]), Vec<usize>>::new();
        for (index, digest) in samples {
            buckets
                .entry((scan.files[index].stamp.length, digest))
                .or_default()
                .push(index);
        }
        // A sample can exclude candidates, but only full hashes can form groups.
        small.extend(
            buckets
                .into_values()
                .filter(|group| group.len() > 1)
                .flatten(),
        );
        small.extend(direct);
        candidates = small;
    }
    let (fresh, errors) = hash_indices(
        &scan.files,
        &candidates,
        backend,
        cancelled,
        hashing.workers,
        false,
        budget,
    );
    if let Some(cache) = cache {
        let stored: Vec<_> = fresh
            .iter()
            .filter(|(index, _)| scan.files[*index].stamp.length >= CACHE_MIN_BYTES)
            .filter_map(|(index, digest)| {
                FileFingerprint::from_stamp(&scan.files[*index].stamp).map(|key| (key, *digest))
            })
            .collect();
        if !stored.is_empty() && cache.store_content_hash_many(&stored).is_err() {
            cache_errors += 1;
        }
        if !seen.is_empty() && cache.mark_seen(&seen).is_err() {
            cache_errors += 1;
        }
    }
    let mut digests = cached;
    digests.extend(fresh);
    digests.sort_by_key(|(index, _)| *index);
    let mut result = Plan {
        hash_errors: errors.saturating_add(sample_errors),
        cache_errors,
        ..Default::default()
    };
    let mut by_content = BTreeMap::<u64, BTreeMap<[u8; 32], Vec<usize>>>::new();
    for (index, digest) in digests {
        by_content
            .entry(scan.files[index].stamp.length)
            .or_default()
            .entry(digest)
            .or_default()
            .push(index);
    }
    for by_hash in by_content.into_values() {
        result
            .groups
            .extend(by_hash.into_values().filter(|group| group.len() > 1));
    }
    result.groups.sort_by_key(|group| group[0]);
    result
}

/// Plans duplicate groups sequentially.
pub fn plan(
    scan: &Scan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
) -> Plan {
    plan_bounded(scan, backend, cancelled, 1)
}

#[cfg(test)]
#[path = "../test_support/sandbox.rs"]
pub(crate) mod sandbox;

#[cfg(test)]
#[path = "portable_tests.rs"]
mod tests;
