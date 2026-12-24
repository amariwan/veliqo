//! Durable, incremental fingerprint index.
//!
//! ## Storage choice
//!
//! SQLite (through `rusqlite`, bundled) was chosen over `redb` for this cache:
//! it provides crash recovery through a WAL, cross-process locking with a busy
//! timeout, bounded page-cache memory, SQL for stale-entry pruning and a
//! well-tested corruption story. `redb` is a fine pure-Rust alternative, but it
//! would leave recovery, concurrent writers and budget enforcement to this
//! crate. The index is disposable: losing or rebuilding it only costs hashing
//! time, never user data.
//!
//! Every cached entry is keyed by stable file identity **and** change evidence
//! (size, modification time, metadata change time). A hit only avoids reading;
//! native compare-and-share and descriptor identity checks still decide every
//! mutation.

use crate::sql::SqlConnectionExt;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use veliqo_domain::filesystem::{FileId, FileStamp};
use veliqo_domain::fingerprint::{
    ChunkCache, ChunkFingerprint, ContentHashCache, FileFingerprint, TreeCache, TreeEntry,
};

mod access;
mod access_cache;
mod performance;
mod plans;
pub use access::AccessSnapshot;
pub use access_cache::{AccessCachePolicy, AccessCacheStats};
pub use performance::{PerformanceHint, PerformanceRun, PerformanceSnapshot};
pub use plans::{PlanMember, PlanReadSnapshot, PlanScope, PlanSnapshotHeader, PlanState};

/// Schema version. Older owned databases are migrated in place; newer ones
/// are rejected so an old binary never rewrites a newer schema.
const SCHEMA_VERSION: i64 = crate::sql::migrations::INDEX_VERSION;
/// Oldest schema that can be migrated forward.
const MIN_SCHEMA_VERSION: i64 = 1;
/// SQLite application identifier, ASCII `VELQ`.
const APPLICATION_ID: i64 = crate::sql::migrations::INDEX_APPLICATION_ID;
/// One chunk record: offset (8) + length (4) + BLAKE3 digest (32).
const CHUNK_RECORD_BYTES: usize = 44;
const CHUNK_HEADER_BYTES: usize = 4;
/// Rows per batched write or streamed read.
const BATCH_ROWS: usize = 1024;
/// Rows per streamed read; larger tiles amortize the query overhead.
const STREAM_BATCH: usize = 4096;
/// Bound the memory used to decode or encode a streamed fingerprint page.
const CHUNKS_PER_PAGE: usize = 1024;
/// Streamed pages have a separate limit; they never need to be loaded at once.
const MAX_STREAMED_CHUNKS: usize = 100_000_000;
/// One tree record: path is the variable key, then the fixed columns.
const TREE_KIND_FILE: i64 = 0;
const TREE_KIND_DIRECTORY: i64 = 1;
const TREE_UNTRUSTED: u8 = 0;
const TREE_TRUSTED: u8 = 1;
const TREE_HISTORY_LOST: u8 = 2;
/// Structural bound for a cached file. The planner applies its own, smaller,
/// working-set bound.
pub const MAX_CHUNKS_PER_FILE: usize = 1_000_000;

/// Resource and retention budgets for the index.
#[derive(Debug, Clone)]
pub struct IndexConfig {
    /// Location of the SQLite content index.
    pub path: PathBuf,
    /// SQLite page cache in KiB.
    pub memory_kib: u32,
    /// Soft database-size budget. Oldest entries are pruned to stay below it.
    pub max_bytes: Option<u64>,
    /// Maximum number of file rows.
    pub max_entries: Option<u64>,
    /// Keep file rows last used within this many runs. Tree rows are kept
    /// until the size budget evicts the least recently seen ones.
    pub keep_runs: u64,
    /// How long to wait for another process holding the write lock.
    pub busy_timeout: Duration,
    /// Optional memory-mapped I/O window. Zero disables mapping.
    pub mmap_bytes: u64,
    /// Admission policy for the bounded process-local access profile cache.
    pub access_cache_policy: AccessCachePolicy,
}

impl IndexConfig {
    /// Set default resource and retention budgets for the database path.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            memory_kib: 16 * 1024,
            max_bytes: Some(512 * 1024 * 1024),
            max_entries: Some(1_000_000),
            keep_runs: 3,
            busy_timeout: Duration::from_secs(5),
            mmap_bytes: 0,
            access_cache_policy: AccessCachePolicy::default(),
        }
    }

    /// Resolve the same index and budgets for every optimization entry point.
    pub fn for_optimization(config: &veliqo_domain::optimization::OptimizeConfig) -> Option<Self> {
        if !config.use_cache {
            return None;
        }
        let mut settings = Self::new(config.index_path.clone().or_else(default_index_path)?);
        if let Some(memory) = config.index_memory_kib {
            settings.memory_kib = memory;
        }
        if let Some(bytes) = config.index_max_bytes {
            settings.max_bytes = Some(bytes);
        }
        Some(settings)
    }
}

/// Default index location next to the other Veliqo caches.
pub fn default_index_path() -> Option<PathBuf> {
    super::cache::default_cache_path().map(|path| path.with_file_name("fingerprints.sqlite"))
}

/// Statistics of one pruning pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneStats {
    /// Number of stale entries removed.
    pub stale_removed: u64,
    /// Number of entries removed to meet the size budget.
    pub budget_removed: u64,
    /// Number of tree entries removed.
    pub tree_removed: u64,
    /// Number of entries remaining after pruning.
    pub remaining: u64,
    /// Database, in bytes.
    pub database_bytes: u64,
}

fn db_error(error: rusqlite::Error) -> io::Error {
    let kind = match &error {
        rusqlite::Error::SqliteFailure(code, _) => match code.code {
            rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase => {
                io::ErrorKind::InvalidData
            }
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                io::ErrorKind::WouldBlock
            }
            _ => io::ErrorKind::Other,
        },
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("fingerprint index: {error}"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// File rows are keyed by this exact tuple. Comparing the parts in Rust keeps
/// `NULL` timestamps unambiguous and avoids SQL comparison pitfalls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct KeyParts {
    volume: i64,
    length: i64,
    mtime_s: Option<i64>,
    mtime_ns: Option<i64>,
    ctime_s: Option<i64>,
    ctime_ns: Option<i64>,
}

impl KeyParts {
    fn new(key: &FileFingerprint) -> Self {
        Self {
            // Bit-cast keeps the full unsigned range exact.
            volume: key.id.volume as i64,
            length: key.length as i64,
            mtime_s: key.modified.map(|(s, _)| s),
            mtime_ns: key.modified.map(|(_, n)| n),
            ctime_s: key.change.map(|(s, _)| s),
            ctime_ns: key.change.map(|(_, n)| n),
        }
    }

    fn file_bytes(key: &FileFingerprint) -> [u8; 16] {
        key.id.file.to_le_bytes()
    }
}

#[derive(Debug, Clone)]
struct Row {
    parts: KeyParts,
    chunk_params: i64,
    whole_hash: Option<Vec<u8>>,
}

fn read_row(connection: &Connection, volume: i64, file: &[u8]) -> rusqlite::Result<Option<Row>> {
    use crate::sql::typed::{self, FileLookup};
    Ok(typed::query::<FileLookup>(connection, (volume, file))
        .optional()?
        .map(|record| Row {
            parts: KeyParts {
                volume,
                length: record.length,
                mtime_s: record.mtime_s,
                mtime_ns: record.mtime_ns,
                ctime_s: record.ctime_s,
                ctime_ns: record.ctime_ns,
            },
            chunk_params: record.chunk_params,
            whole_hash: record.whole_hash,
        }))
}

fn write_row(
    transaction: &Transaction<'_>,
    key: &FileFingerprint,
    parts: &KeyParts,
    chunk_params: i64,
    chunks: Option<&[u8]>,
    whole_hash: Option<&[u8]>,
    last_seen: i64,
) -> rusqlite::Result<()> {
    transaction.execute_registered(
        crate::sql::index::QueryId::FilesWriteRowInsert,
        params![
            parts.volume,
            KeyParts::file_bytes(key).as_slice(),
            parts.length,
            parts.mtime_s,
            parts.mtime_ns,
            parts.ctime_s,
            parts.ctime_ns,
            chunk_params,
            chunks,
            whole_hash,
            last_seen,
        ],
    )?;
    Ok(())
}

/// Encodes chunk records. `offset` grows monotonically, but structural
/// validation happens when the planner reads them back.
fn encode_chunks(chunks: &[ChunkFingerprint]) -> io::Result<Vec<u8>> {
    if chunks.len() > MAX_CHUNKS_PER_FILE {
        return Err(invalid("too many chunks"));
    }
    let count = u32::try_from(chunks.len()).map_err(|_| invalid("too many chunks"))?;
    let mut payload = Vec::with_capacity(CHUNK_HEADER_BYTES + chunks.len() * CHUNK_RECORD_BYTES);
    payload.extend_from_slice(&count.to_le_bytes());
    for chunk in chunks {
        payload.extend_from_slice(&chunk.offset.to_le_bytes());
        payload.extend_from_slice(&chunk.length.to_le_bytes());
        payload.extend_from_slice(&chunk.hash);
    }
    Ok(payload)
}

fn decode_chunks(payload: &[u8]) -> io::Result<Vec<ChunkFingerprint>> {
    if payload.len() < CHUNK_HEADER_BYTES {
        return Err(invalid("truncated chunk payload"));
    }
    let count = u32::from_le_bytes(
        payload[..CHUNK_HEADER_BYTES]
            .try_into()
            .map_err(|_| invalid("truncated chunk payload"))?,
    ) as usize;
    if count > MAX_CHUNKS_PER_FILE {
        return Err(invalid("chunk payload exceeds the structural limit"));
    }
    let expected = count
        .checked_mul(CHUNK_RECORD_BYTES)
        .and_then(|n| n.checked_add(CHUNK_HEADER_BYTES))
        .ok_or_else(|| invalid("chunk payload size overflow"))?;
    if payload.len() != expected {
        return Err(invalid("chunk payload length mismatch"));
    }
    let mut chunks = Vec::with_capacity(count);
    for record in payload[CHUNK_HEADER_BYTES..]
        .as_chunks::<CHUNK_RECORD_BYTES>()
        .0
    {
        let offset = u64::from_le_bytes(record[..8].try_into().map_err(|_| invalid("chunk"))?);
        let length = u32::from_le_bytes(record[8..12].try_into().map_err(|_| invalid("chunk"))?);
        let hash = record[12..44].try_into().map_err(|_| invalid("chunk"))?;
        chunks.push(ChunkFingerprint {
            offset,
            length,
            hash,
        });
    }
    Ok(chunks)
}

fn digest_bytes(value: Option<&[u8]>) -> Option<[u8; 32]> {
    value.and_then(|bytes| bytes.try_into().ok())
}

/// Encoded path bytes. Unix paths are arbitrary bytes kept exactly; other
/// platforms store the lossy UTF-8 form.
fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(bytes.to_vec()).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

fn path_from_owned_bytes(bytes: Vec<u8>) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(&bytes).into_owned().into()
    }
}

/// Native path separator, so subtree prefixes match stored paths.
#[cfg(windows)]
const SEPARATOR: u8 = b'\\';
#[cfg(not(windows))]
const SEPARATOR: u8 = b'/';

/// Half-open byte range `[prefix, upper)` covering every path strictly below
/// `path` in the tree table's lexicographic key order.
fn subtree_range(path: &Path) -> (Vec<u8>, Vec<u8>) {
    let mut prefix = path_bytes(path);
    if prefix.last() != Some(&SEPARATOR) {
        prefix.push(SEPARATOR);
    }
    let mut upper = prefix.clone();
    while let Some(last) = upper.last_mut() {
        if *last == u8::MAX {
            upper.pop();
        } else {
            *last += 1;
            break;
        }
    }
    (prefix, upper)
}

/// A persisted tree row.
struct TreeRow {
    stamp: FileStamp,
    directory: bool,
    generation: u32,
}

fn read_tree_row(connection: &Connection, path: &[u8]) -> rusqlite::Result<Option<TreeRow>> {
    use crate::sql::typed::{self, TreeLookup};
    Ok(typed::query::<TreeLookup>(connection, (path,))
        .optional()?
        .map(|record| TreeRow {
            stamp: FileStamp {
                id: file_id(record.volume, &record.file),
                length: record.length.max(0) as u64,
                modified: system_time(record.mtime_s, record.mtime_ns),
                change: record.ctime_s.zip(record.ctime_ns),
            },
            directory: record.kind == TREE_KIND_DIRECTORY,
            generation: record.generation.clamp(0, i64::from(u32::MAX)) as u32,
        }))
}

/// Rebuilds a `FileId` from its stored parts.
fn file_id(volume: i64, file: &[u8]) -> Option<FileId> {
    let file: [u8; 16] = file.try_into().ok()?;
    Some(FileId {
        volume: volume as u64,
        file: u128::from_le_bytes(file),
    })
}

fn system_time(seconds: Option<i64>, nanos: Option<i64>) -> Option<std::time::SystemTime> {
    let (seconds, nanos) = seconds.zip(nanos)?;
    let nanos = u32::try_from(nanos).ok().filter(|n| *n < 1_000_000_000)?;
    let time = if seconds >= 0 {
        std::time::UNIX_EPOCH.checked_add(Duration::new(seconds as u64, nanos))?
    } else {
        std::time::UNIX_EPOCH
            .checked_sub(Duration::new((-seconds - 1) as u64, 1_000_000_000 - nanos))?
    };
    Some(time)
}

fn time_parts(time: Option<std::time::SystemTime>) -> (Option<i64>, Option<i64>) {
    match time.map(veliqo_domain::fingerprint::unix_parts) {
        Some((seconds, nanos)) => (Some(seconds), Some(nanos)),
        None => (None, None),
    }
}

/// A SQLite-backed fingerprint index.
///
/// Instances are cheap to clone nothing: open one per process and share it.
/// Cross-process access is serialized by SQLite; in-process access by a mutex.
pub struct ChunkIndex {
    connection: Mutex<Connection>,
    access_cache: Mutex<access_cache::ProfileCache>,
    /// Connection-local identity for validating immutable read snapshots.
    snapshot_owner: Arc<()>,
    path: PathBuf,
    chunk_params: i64,
    last_seen: i64,
    keep_runs: u64,
    max_entries: Option<u64>,
    max_bytes: Option<u64>,
    recovered_from: Option<PathBuf>,
    /// Only a live change watcher may raise this. It is never persisted: a new
    /// process starts untrusted and must rescan before trusting its tree.
    tree_trust: AtomicU8,
}

impl ChunkIndex {
    /// Opens (or creates) the index and starts a new logical run.
    ///
    /// `chunk_params` identifies the chunking algorithm and parameters. Rows
    /// recorded with different parameters are invalidated for chunk lookups
    /// but keep their whole-file hashes.
    pub fn open(config: &IndexConfig, chunk_params: u64) -> io::Result<Self> {
        // SQLite's cache target and optional mapped window are per connection.
        // Reject unrepresentable or excessive budgets before opening any file.
        if !(64..=65_536).contains(&config.memory_kib) || config.mmap_bytes > 256 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "index cache must be 64..=65536 KiB and mmap at most 256 MiB",
            ));
        }
        let mut path = config.path.clone();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            #[cfg(not(unix))]
            std::fs::create_dir_all(parent)?;
        }
        // SQLite's no-follow open rejects paths whose ancestors are symlinks
        // (for example `/var` on macOS), so resolve the parent directory. The
        // final component is still validated and opened without following.
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(parent) = std::fs::canonicalize(parent)
        {
            path = parent.join(name);
        }
        validate_index_path(&path)?;
        // Keep a damaged index intact. A replacement lives beside it so that
        // recovery never renames or removes a file at a path that may change.
        let mut recovered_from = None;
        let connection = match open_configured_with_retry(&path, config, chunk_params) {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::InvalidData && owned_by_veliqo(&path) => {
                let original = path.clone();
                let mut name = path.as_os_str().to_os_string();
                name.push(".recovered-v1");
                path = PathBuf::from(name);
                validate_index_path(&path)?;
                let mut create = std::fs::OpenOptions::new();
                create.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    create.mode(0o600);
                }
                match create.open(&path) {
                    Ok(_) => {}
                    Err(error)
                        if error.kind() == io::ErrorKind::AlreadyExists
                            && owned_by_veliqo(&path) => {}
                    Err(error) => return Err(error),
                }
                let connection = open_configured_with_retry(&path, config, chunk_params)?;
                recovered_from = Some(original);
                connection
            }
            Err(error) => return Err(error),
        };
        let last_seen = begin_run(&connection).map_err(db_error)?;
        Ok(Self {
            connection: Mutex::new(connection),
            access_cache: Mutex::new(access_cache::ProfileCache::new(config.access_cache_policy)),
            snapshot_owner: Arc::new(()),
            path,
            chunk_params: chunk_params as i64,
            last_seen,
            keep_runs: config.keep_runs,
            max_entries: config.max_entries,
            max_bytes: config.max_bytes,
            recovered_from,
            tree_trust: AtomicU8::new(TREE_UNTRUSTED),
        })
    }

    /// Return the path associated with this value.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The damaged index retained when a replacement index was opened.
    pub fn recovered_from(&self) -> Option<&Path> {
        self.recovered_from.as_deref()
    }

    /// Run the operation with the supplied inputs.
    pub fn run(&self) -> i64 {
        self.last_seen
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn merge_chunks(
        &self,
        transaction: &Transaction<'_>,
        key: &FileFingerprint,
        chunks: &[ChunkFingerprint],
    ) -> io::Result<()> {
        let parts = KeyParts::new(key);
        let file = KeyParts::file_bytes(key);
        let payload = encode_chunks(chunks)?;
        let existing = read_row(transaction, parts.volume, &file).map_err(db_error)?;
        let whole_hash = existing
            .as_ref()
            .filter(|row| row.parts == parts && row.chunk_params == self.chunk_params)
            .and_then(|row| row.whole_hash.clone());
        write_row(
            transaction,
            key,
            &parts,
            self.chunk_params,
            Some(&payload),
            whole_hash.as_deref(),
            self.last_seen,
        )
        .map_err(db_error)
    }

    /// Stores whole-file digests in one statement per row.
    ///
    /// Chunk data survives only when the stored row describes the same
    /// identity; otherwise it belongs to an older version of the file.
    fn store_hashes(
        &self,
        transaction: &Transaction<'_>,
        entries: &[(FileFingerprint, [u8; 32])],
    ) -> io::Result<()> {
        let mut statement = transaction
            .prepare_cached(crate::sql::index::HASHES_UPSERT)
            .map_err(db_error)?;
        for (key, digest) in entries {
            let parts = KeyParts::new(key);
            crate::sql::METRICS
                .timed(crate::sql::index::QueryId::HashesUpsert, || {
                    statement.execute(params![
                        parts.volume,
                        KeyParts::file_bytes(key).as_slice(),
                        parts.length,
                        parts.mtime_s,
                        parts.mtime_ns,
                        parts.ctime_s,
                        parts.ctime_ns,
                        self.chunk_params,
                        digest.as_slice(),
                        self.last_seen,
                    ])
                })
                .map_err(db_error)?;
        }
        Ok(())
    }

    /// Prunes stale and over-budget entries. Call once after a discovery pass.
    pub fn prune(&self) -> io::Result<PruneStats> {
        let mut connection = self.lock();
        let mut stats = PruneStats::default();
        {
            let transaction = connection.transaction().map_err(db_error)?;
            // Rows not touched for `keep_runs` runs are stale. Rows from the
            // current run are always newer than the threshold.
            let keep = i64::try_from(self.keep_runs).unwrap_or(i64::MAX);
            let stale = crate::sql::METRICS
                .timed(crate::sql::index::QueryId::PruneStaleFiles, || {
                    transaction.execute(
                        crate::sql::index::PRUNE_STALE_FILES,
                        params![self.last_seen.saturating_sub(keep)],
                    )
                })
                .map_err(db_error)?;
            stats.stale_removed = stale as u64;
            // Partial observations expire independently of fingerprint runs.
            let cutoff = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0)
                .saturating_sub(90 * 24 * 60 * 60);
            transaction
                .execute_registered(
                    crate::sql::index::QueryId::FilesPruneDelete,
                    params![cutoff],
                )
                .map_err(db_error)?;
            if let Some(limit) = self.max_entries {
                transaction
                    .execute_registered(
                        crate::sql::index::QueryId::FilesPruneDelete2,
                        params![i64::try_from(limit).unwrap_or(i64::MAX)],
                    )
                    .map_err(db_error)?;
            }
            transaction.commit().map_err(db_error)?;
        }
        // Budget enforcement is separate so each step can stop early.
        for _ in 0..64 {
            let entries: i64 = connection
                .query_registered(crate::sql::index::QueryId::FilesPruneSelect, [], |row| {
                    row.get(0)
                })
                .map_err(db_error)?;
            let pages: i64 = connection
                .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA, [], |row| {
                    row.get(0)
                })
                .map_err(db_error)?;
            let page_size: i64 = connection
                .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA_2, [], |row| {
                    row.get(0)
                })
                .map_err(db_error)?;
            stats.database_bytes = (pages as u64).saturating_mul(page_size as u64);
            stats.remaining = entries as u64;
            let over_entries = self
                .max_entries
                .map(|limit| (entries as u64).saturating_sub(limit))
                .unwrap_or(0);
            let over_bytes = self
                .max_bytes
                .filter(|limit| stats.database_bytes > *limit)
                // Free roughly a tenth of the budget per pass.
                .map(|limit| (stats.database_bytes - limit).max(limit / 10).max(1))
                .unwrap_or(0);
            if over_entries == 0 && over_bytes == 0 {
                break;
            }
            // A byte budget also covers access profiles and tree rows, which
            // can outnumber (or exist without) fingerprint rows. Bound the
            // number of passes without shrinking those batches to `entries`.
            let batch = if over_bytes > 0 {
                over_entries.max(1024)
            } else {
                over_entries.max(1024).min(entries.max(1) as u64)
            } as i64;
            let mut removed = connection
                .execute(crate::sql::index::PRUNE_BUDGET_FILES, params![batch])
                .map_err(db_error)?;
            stats.budget_removed += removed as u64;
            if removed == 0 && over_bytes > 0 {
                removed = connection
                    .execute_registered(
                        crate::sql::index::QueryId::FilesPruneDelete3,
                        params![batch],
                    )
                    .map_err(db_error)?;
                stats.budget_removed += removed as u64;
            }
            if removed == 0 && over_bytes > 0 {
                // A missing descendant makes its cached ancestors incomplete.
                // Mark the exact rows before deleting them in the same write
                // transaction, including across process restarts.
                let transaction = connection.transaction().map_err(db_error)?;
                transaction
                    .execute_registered(crate::sql::index::QueryId::TreeMarkPruned, params![batch])
                    .map_err(db_error)?;
                removed = transaction
                    .execute(crate::sql::index::PRUNE_BUDGET_TREE, params![batch])
                    .map_err(db_error)?;
                transaction.commit().map_err(db_error)?;
                stats.tree_removed += removed as u64;
            }
            if removed == 0 {
                break;
            }
            connection
                .execute_batch(crate::sql::statements::FILES_PRUNE_PRAGMA_3)
                .map_err(db_error)?;
        }
        let pages: i64 = connection
            .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        let page_size: i64 = connection
            .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA_2, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        stats.database_bytes = (pages as u64).saturating_mul(page_size as u64);
        stats.remaining = connection
            .query_registered(crate::sql::index::QueryId::FilesPruneSelect, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        Ok(stats)
    }

    /// Drops every row for a file identity (for example after deletion).
    pub fn remove_file(&self, key: &FileFingerprint) -> io::Result<bool> {
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        let removed = transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesRemoveFileDelete,
                params![
                    KeyParts::new(key).volume,
                    KeyParts::file_bytes(key).as_slice()
                ],
            )
            .map_err(db_error)?;
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesRemoveFileDelete2,
                params![
                    KeyParts::new(key).volume,
                    KeyParts::file_bytes(key).as_slice()
                ],
            )
            .map_err(db_error)?;
        transaction.commit().map_err(db_error)?;
        Ok(removed > 0)
    }

    /// Runs a WAL checkpoint so the main database reflects committed state.
    pub fn checkpoint(&self) -> io::Result<()> {
        let connection = self.lock();
        connection
            .query_row(crate::sql::statements::FILES_CHECKPOINT_PRAGMA, [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|_| ())
            .map_err(db_error)
    }

    /// Raises or lowers trust in the persisted tree.
    ///
    /// Only a change watcher that covered the whole interval since the tree
    /// was recorded may raise it. After history loss, raising it explicitly
    /// asserts that a full scan has completed. A new process starts untrusted.
    pub fn set_tree_trusted(&self, trusted: bool) {
        if trusted {
            self.tree_trust.store(TREE_TRUSTED, Ordering::SeqCst);
        } else {
            let _ = self.tree_trust.compare_exchange(
                TREE_TRUSTED,
                TREE_UNTRUSTED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
    }

    /// Check whether the indexed tree observation can be reused.
    pub fn tree_trusted(&self) -> bool {
        self.tree_trust.load(Ordering::SeqCst) == TREE_TRUSTED
    }

    pub(crate) fn mark_tree_history_lost(&self) {
        self.tree_trust.store(TREE_HISTORY_LOST, Ordering::SeqCst);
    }

    pub(crate) fn tree_history_lost(&self) -> bool {
        self.tree_trust.load(Ordering::SeqCst) == TREE_HISTORY_LOST
    }

    pub(crate) fn trust_reconciled_tree(&self) -> bool {
        match self.tree_trust.compare_exchange(
            TREE_UNTRUSTED,
            TREE_TRUSTED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) | Err(TREE_TRUSTED) => true,
            Err(_) => false,
        }
    }

    /// Records that a device number currently denotes a filesystem identity.
    ///
    /// Device numbers are reused across remounts. When a stored identity no
    /// longer matches, every row for that volume is discarded because inode
    /// numbers may now refer to different files. Returns whether that happened.
    pub fn observe_volume(&self, volume: u64, identity: &str, anchor: &Path) -> io::Result<bool> {
        if identity.is_empty() || identity.len() > 256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid volume identity",
            ));
        }
        let volume = volume as i64;
        let anchor = path_bytes(anchor);
        if anchor.len() > 32768 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "volume anchor too large",
            ));
        }
        let mut connection = self.lock();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let stored: Option<(i64, i64)> = transaction
            .query_registered(
                crate::sql::index::QueryId::VolumeIdentity,
                params![volume, identity.as_bytes()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        if let Some((1, last_seen)) = stored {
            if last_seen < self.last_seen {
                transaction
                    .execute_registered(
                        crate::sql::index::QueryId::VolumeTouch,
                        params![self.last_seen, volume],
                    )
                    .map_err(db_error)?;
            }
            transaction.commit().map_err(db_error)?;
            return Ok(false);
        }
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesObserveVolumeDelete,
                [volume],
            )
            .map_err(db_error)?;
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesObserveVolumeDelete2,
                [volume],
            )
            .map_err(db_error)?;
        let replaced = stored.is_some_and(|(state, _)| state == 2);
        if replaced {
            transaction
                .execute_registered(crate::sql::index::QueryId::VolumeDeleteFiles, [volume])
                .map_err(db_error)?;
            transaction
                .execute_registered(crate::sql::index::QueryId::VolumeDeleteTree, [volume])
                .map_err(db_error)?;
        }
        transaction
            .execute_registered(
                crate::sql::index::QueryId::VolumeUpsert,
                params![volume, identity.as_bytes(), anchor, self.last_seen],
            )
            .map_err(db_error)?;
        transaction.commit().map_err(db_error)?;
        if replaced {
            self.mark_tree_history_lost();
        }
        Ok(replaced)
    }

    /// Removes a path and every recorded descendant. Returns rows removed.
    pub fn forget_subtree(&self, path: &Path) -> io::Result<u64> {
        let connection = self.lock();
        forget_subtree_locked(&connection, path)
    }

    /// Removes every recorded tree row. Returns rows removed.
    pub fn remove_all_tree_rows(&self) -> io::Result<u64> {
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        let removed = transaction
            .execute_registered(crate::sql::index::QueryId::FilesRemoveAllTreeRowsDelete, [])
            .map_err(db_error)?;
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesRemoveAllTreeRowsDelete2,
                [],
            )
            .map_err(db_error)?;
        transaction.commit().map_err(db_error)?;
        Ok(removed as u64)
    }

    /// Invalidates changed paths atomically.
    ///
    /// Each path's recorded subtree is dropped and its whole ancestor chain is
    /// marked dirty, so the next scan re-reads the parent directories instead
    /// of trusting a cached listing that cannot know about new entries.
    pub fn invalidate_paths(&self, paths: &[PathBuf]) -> io::Result<u64> {
        if paths.is_empty() {
            return Ok(0);
        }
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        let removed = {
            let mut delete = transaction
                .prepare_cached(crate::sql::index::TREE_DELETE_SUBTREE)
                .map_err(db_error)?;
            let mut dirty = transaction
                .prepare_cached(crate::sql::index::TREE_MARK_DIRTY)
                .map_err(db_error)?;
            let mut removed = 0u64;
            for path in paths {
                let (prefix, upper) = subtree_range(path);
                removed += crate::sql::METRICS
                    .timed(crate::sql::index::QueryId::TreeDeleteSubtree, || {
                        delete.execute(params![path_bytes(path), prefix, upper])
                    })
                    .map_err(db_error)? as u64;
                let mut current = Some(path.as_path());
                let mut depth = 0;
                while let Some(candidate) = current {
                    crate::sql::METRICS
                        .timed(crate::sql::index::QueryId::TreeMarkDirty, || {
                            dirty.execute(params![path_bytes(candidate)])
                        })
                        .map_err(db_error)?;
                    depth += 1;
                    if depth >= 256 {
                        break;
                    }
                    current = candidate.parent();
                }
            }
            removed
        };
        transaction.commit().map_err(db_error)?;
        Ok(removed)
    }

    /// Streams recorded descendants of `path` in bounded batches.
    ///
    /// The visitor must not call back into this index. Returns `false` if the
    /// visitor stopped the iteration early.
    pub fn visit_subtree(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf, &TreeEntry) -> bool,
    ) -> io::Result<bool> {
        let (prefix, upper) = subtree_range(path);
        let mut cursor = prefix.clone();
        loop {
            let rows = {
                let connection = self.lock();
                let mut statement = connection
                    .prepare_cached(crate::sql::index::TREE_STREAM)
                    .map_err(db_error)?;
                crate::sql::METRICS
                    .timed(crate::sql::index::QueryId::TreeStream, || {
                        statement
                            .query_map(
                                params![prefix, upper, cursor, STREAM_BATCH as i64],
                                |row| {
                                    Ok((
                                        row.get::<_, Vec<u8>>(0)?,
                                        row.get::<_, i64>(1)?,
                                        match row.get_ref(2)? {
                                            rusqlite::types::ValueRef::Blob(bytes) => {
                                                bytes.try_into().ok()
                                            }
                                            value => {
                                                return Err(rusqlite::Error::InvalidColumnType(
                                                    2,
                                                    "file".into(),
                                                    value.data_type(),
                                                ));
                                            }
                                        },
                                        row.get::<_, i64>(3)?,
                                        row.get::<_, i64>(4)?,
                                        row.get::<_, Option<i64>>(5)?,
                                        row.get::<_, Option<i64>>(6)?,
                                        row.get::<_, Option<i64>>(7)?,
                                        row.get::<_, Option<i64>>(8)?,
                                        row.get::<_, i64>(9)?,
                                    ))
                                },
                            )?
                            .collect::<rusqlite::Result<Vec<_>>>()
                    })
                    .map_err(db_error)?
            };
            if rows.is_empty() {
                return Ok(true);
            }
            // Only the final key is needed for the next page.
            cursor.clone_from(&rows.last().expect("nonempty page").0);
            for (
                raw,
                volume,
                file,
                kind,
                length,
                mtime_s,
                mtime_ns,
                ctime_s,
                ctime_ns,
                generation,
            ) in rows
            {
                let entry = TreeEntry {
                    stamp: FileStamp {
                        id: file
                            .as_ref()
                            .and_then(|bytes: &[u8; 16]| file_id(volume, bytes)),
                        length: length.max(0) as u64,
                        modified: system_time(mtime_s, mtime_ns),
                        change: ctime_s.zip(ctime_ns),
                    },
                    directory: kind == TREE_KIND_DIRECTORY,
                    generation: generation.clamp(0, i64::from(u32::MAX)) as u32,
                };
                if !visit(path_from_owned_bytes(raw), &entry) {
                    return Ok(false);
                }
            }
        }
    }

    /// Compacts the database and refreshes query-planner statistics.
    pub fn compact(&self) -> io::Result<CompactStats> {
        let connection = self.lock();
        let before_bytes = database_bytes(&connection)?;
        connection
            .execute_batch(crate::sql::statements::FILES_PRUNE_PRAGMA_3)
            .map_err(db_error)?;
        // `PRAGMA optimize` may or may not return a recommendation row.
        {
            let mut statement = connection
                .prepare(crate::sql::statements::FILES_COMPACT_PRAGMA)
                .map_err(db_error)?;
            let mut rows = statement.query([]).map_err(db_error)?;
            let _ = rows.next().map_err(db_error)?;
        }
        connection
            .query_row(crate::sql::statements::FILES_CHECKPOINT_PRAGMA, [], |_| {
                Ok(())
            })
            .map_err(db_error)?;
        let after_bytes = database_bytes(&connection)?;
        Ok(CompactStats {
            before_bytes,
            after_bytes,
            freed_bytes: before_bytes.saturating_sub(after_bytes),
        })
    }

    /// Current row counts and storage use, without loading rows into memory.
    pub fn stats(&self) -> io::Result<IndexStats> {
        let connection = self.lock();
        let files = connection
            .query_registered(crate::sql::index::QueryId::FilesPruneSelect, [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(db_error)?;
        let tree = connection
            .query_registered(crate::sql::index::QueryId::FilesStatsSelect, [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(db_error)?;
        let pages: i64 = connection
            .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        let free: i64 = connection
            .query_row(crate::sql::statements::FILES_STATS_PRAGMA, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        let page_size: i64 = connection
            .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA_2, [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        Ok(IndexStats {
            files: files.max(0) as u64,
            tree_entries: tree.max(0) as u64,
            database_bytes: (pages.max(0) as u64).saturating_mul(page_size.max(0) as u64),
            free_bytes: (free.max(0) as u64).saturating_mul(page_size.max(0) as u64),
            run: self.last_seen,
        })
    }
}

fn database_bytes(connection: &Connection) -> io::Result<u64> {
    let pages: i64 = connection
        .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA, [], |row| {
            row.get(0)
        })
        .map_err(db_error)?;
    let page_size: i64 = connection
        .query_row(crate::sql::statements::FILES_PRUNE_PRAGMA_2, [], |row| {
            row.get(0)
        })
        .map_err(db_error)?;
    Ok((pages.max(0) as u64).saturating_mul(page_size.max(0) as u64))
}

fn forget_subtree_locked(connection: &Connection, path: &Path) -> io::Result<u64> {
    let (prefix, upper) = subtree_range(path);
    let exact = path_bytes(path);
    let removed = connection
        .execute(
            crate::sql::index::TREE_DELETE_SUBTREE,
            params![exact, prefix, upper],
        )
        .map_err(db_error)?;
    Ok(removed as u64)
}

/// Statistics of one compaction pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactStats {
    /// Before, in bytes.
    pub before_bytes: u64,
    /// After, in bytes.
    pub after_bytes: u64,
    /// Freed, in bytes.
    pub freed_bytes: u64,
}

/// Point-in-time index usage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    /// Number of files observed.
    pub files: u64,
    /// Number of stored tree entries.
    pub tree_entries: u64,
    /// Database, in bytes.
    pub database_bytes: u64,
    /// Free, in bytes.
    pub free_bytes: u64,
    /// Identifier of the associated indexing run.
    pub run: i64,
}

// Fields used by pruning; declared separately to keep the constructor readable.
impl std::fmt::Debug for ChunkIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChunkIndex")
            .field("path", &self.path)
            .field("run", &self.last_seen)
            .finish_non_exhaustive()
    }
}

impl ChunkCache for ChunkIndex {
    fn load_chunks(&self, key: &FileFingerprint) -> io::Result<Option<Vec<ChunkFingerprint>>> {
        self.load_chunks_bounded(key, MAX_CHUNKS_PER_FILE)
    }

    fn load_chunks_bounded(
        &self,
        key: &FileFingerprint,
        limit: usize,
    ) -> io::Result<Option<Vec<ChunkFingerprint>>> {
        let parts = KeyParts::new(key);
        let file = KeyParts::file_bytes(key);
        let connection = self.lock();
        let max_bytes = limit.min(MAX_CHUNKS_PER_FILE) * CHUNK_RECORD_BYTES + CHUNK_HEADER_BYTES;
        // Filter in SQLite so an oversized or stale blob is never copied into memory.
        let chunks = connection
            .query_registered(
                crate::sql::index::QueryId::FilesLoadChunksBoundedSelect,
                params![
                    parts.volume,
                    file.as_slice(),
                    parts.length,
                    parts.mtime_s,
                    parts.mtime_ns,
                    parts.ctime_s,
                    parts.ctime_ns,
                    self.chunk_params,
                    max_bytes as i64
                ],
                |row| match row.get_ref(0)? {
                    rusqlite::types::ValueRef::Blob(payload) => Ok(decode_chunks(payload)),
                    _ => Err(rusqlite::Error::InvalidColumnType(
                        0,
                        "chunks".into(),
                        row.get_ref(0)?.data_type(),
                    )),
                },
            )
            .optional()
            .map_err(db_error)?;
        chunks.transpose()
    }

    fn load_chunks_many_bounded(
        &self,
        keys: &[(FileFingerprint, usize)],
    ) -> io::Result<Vec<Option<Vec<ChunkFingerprint>>>> {
        let mut results = vec![None; keys.len()];
        if keys.is_empty() {
            return Ok(results);
        }
        let connection = self.lock();
        // Bound both the SQL parameter count and the payload decoded per row.
        // Each requested identity retains its own limit even when limits differ.
        for (slots, requests) in results.chunks_mut(256).zip(keys.chunks(256)) {
            let (sql, capacity) = crate::sql::batch::chunks_batch(requests.len())
                .ok_or_else(|| invalid("invalid chunk batch"))?;
            let max_count = requests
                .iter()
                .map(|(_, limit)| *limit)
                .max()
                .unwrap_or(0)
                .min(MAX_CHUNKS_PER_FILE);
            let max_bytes = max_count * CHUNK_RECORD_BYTES + CHUNK_HEADER_BYTES;
            let mut values = Vec::with_capacity(2 + capacity * 2);
            values.push(rusqlite::types::Value::Integer(self.chunk_params));
            values.push(rusqlite::types::Value::Integer(max_bytes as i64));
            let mut positions = std::collections::HashMap::<_, Vec<usize>>::new();
            for (position, (key, _)) in requests.iter().enumerate() {
                let parts = KeyParts::new(key);
                let file = KeyParts::file_bytes(key);
                positions.entry((parts, file)).or_default().push(position);
                values.push(rusqlite::types::Value::Integer(parts.volume));
                values.push(rusqlite::types::Value::Blob(file.to_vec()));
            }
            values.resize(2 + capacity * 2, rusqlite::types::Value::Null);
            let mut statement = connection.prepare_cached(sql).map_err(db_error)?;
            crate::sql::METRICS.timed(crate::sql::index::QueryId::FilesLoadChunksBatch, || {
                let mut rows = statement
                    .query(rusqlite::params_from_iter(values.iter()))
                    .map_err(db_error)?;
                while let Some(row) = rows.next().map_err(db_error)? {
                    let parts = KeyParts {
                        volume: row.get(0).map_err(db_error)?,
                        length: row.get(2).map_err(db_error)?,
                        mtime_s: row.get(3).map_err(db_error)?,
                        mtime_ns: row.get(4).map_err(db_error)?,
                        ctime_s: row.get(5).map_err(db_error)?,
                        ctime_ns: row.get(6).map_err(db_error)?,
                    };
                    let file = match row.get_ref(1).map_err(db_error)? {
                        rusqlite::types::ValueRef::Blob(bytes) => <[u8; 16]>::try_from(bytes)
                            .map_err(|_| invalid("invalid file identity"))?,
                        _ => return Err(invalid("invalid file identity")),
                    };
                    let payload = match row.get_ref(7).map_err(db_error)? {
                        rusqlite::types::ValueRef::Blob(bytes) => bytes,
                        rusqlite::types::ValueRef::Null => continue,
                        _ => return Err(invalid("invalid chunk payload")),
                    };
                    if let Some(indices) = positions.get(&(parts, file)) {
                        for &position in indices {
                            let limit = requests[position].1.min(MAX_CHUNKS_PER_FILE);
                            if payload.len() <= limit * CHUNK_RECORD_BYTES + CHUNK_HEADER_BYTES {
                                slots[position] = Some(decode_chunks(payload)?);
                            }
                        }
                    }
                }
                Ok::<_, io::Error>(())
            })?;
        }
        Ok(results)
    }

    fn store_chunks(&self, key: &FileFingerprint, chunks: &[ChunkFingerprint]) -> io::Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        self.merge_chunks(&transaction, key, chunks)?;
        transaction.commit().map_err(db_error)
    }

    fn visit_chunks(
        &self,
        key: &FileFingerprint,
        visit: &mut dyn FnMut(&[ChunkFingerprint]) -> io::Result<()>,
    ) -> io::Result<bool> {
        let parts = KeyParts::new(key);
        let file = KeyParts::file_bytes(key);
        let mut connection = self.lock();
        // Keep the identity row and all pages in the same SQLite snapshot.
        let transaction = connection.transaction().map_err(db_error)?;
        let present: bool = transaction
            .query_registered(
                crate::sql::index::QueryId::FilesVisitChunksSelect,
                params![
                    parts.volume,
                    file.as_slice(),
                    parts.length,
                    parts.mtime_s,
                    parts.mtime_ns,
                    parts.ctime_s,
                    parts.ctime_ns,
                    self.chunk_params
                ],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if !present {
            return Ok(false);
        }
        let mut statement = transaction
            .prepare(crate::sql::statements::FILES_VISIT_CHUNKS_SELECT_2)
            .map_err(db_error)?;
        let mut rows = statement
            .query(params![
                parts.volume,
                file.as_slice(),
                (CHUNKS_PER_PAGE * CHUNK_RECORD_BYTES + CHUNK_HEADER_BYTES) as i64
            ])
            .map_err(db_error)?;
        let mut page = 0usize;
        let mut count = 0usize;
        while let Some(row) = rows.next().map_err(db_error)? {
            let number: i64 = row.get(0).map_err(db_error)?;
            let payload: Option<Vec<u8>> = row.get(1).map_err(db_error)?;
            if number != page as i64 {
                return Err(invalid("missing chunk page"));
            }
            let chunks = decode_chunks(&payload.ok_or_else(|| invalid("oversized chunk page"))?)?;
            count = count.saturating_add(chunks.len());
            if chunks.is_empty() || chunks.len() > CHUNKS_PER_PAGE || count > MAX_STREAMED_CHUNKS {
                return Err(invalid("invalid chunk page"));
            }
            visit(&chunks)?;
            page += 1;
        }
        Ok(page > 0)
    }

    fn store_chunks_stream(
        &self,
        key: &FileFingerprint,
        produce: &mut veliqo_domain::fingerprint::ChunkProducer<'_>,
    ) -> io::Result<bool> {
        let parts = KeyParts::new(key);
        let file = KeyParts::file_bytes(key);
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesStoreChunksStreamInsert,
                params![
                    parts.volume,
                    file.as_slice(),
                    parts.length,
                    parts.mtime_s,
                    parts.mtime_ns,
                    parts.ctime_s,
                    parts.ctime_ns,
                    self.chunk_params,
                    self.last_seen
                ],
            )
            .map_err(db_error)?;
        transaction
            .execute_registered(
                crate::sql::index::QueryId::FilesStoreChunksStreamDelete,
                params![parts.volume, file.as_slice()],
            )
            .map_err(db_error)?;
        let mut chunks = Vec::with_capacity(CHUNKS_PER_PAGE);
        let mut page = 0usize;
        let mut count = 0usize;
        let flush = |chunks: &[ChunkFingerprint], page: usize| -> io::Result<()> {
            let payload = encode_chunks(chunks)?;
            transaction
                .execute_registered(
                    crate::sql::index::QueryId::FilesStoreChunksStreamInsert2,
                    params![parts.volume, file.as_slice(), page as i64, payload],
                )
                .map_err(db_error)?;
            Ok(())
        };
        let limit = self.max_bytes.map_or(MAX_STREAMED_CHUNKS, |bytes| {
            (bytes / (CHUNK_RECORD_BYTES as u64 + 4)).min(MAX_STREAMED_CHUNKS as u64) as usize
        });
        produce(&mut |chunk| {
            if count >= limit {
                return Err(invalid("streamed fingerprint exceeds index budget"));
            }
            count += 1;
            chunks.push(chunk);
            if chunks.len() == CHUNKS_PER_PAGE {
                flush(&chunks, page)?;
                chunks.clear();
                page += 1;
            }
            Ok(())
        })?;
        if count == 0 {
            return Err(invalid("empty streamed fingerprint"));
        }
        if !chunks.is_empty() {
            flush(&chunks, page)?;
        }
        transaction.commit().map_err(db_error)?;
        Ok(true)
    }

    fn store_chunks_many(
        &self,
        entries: &[(FileFingerprint, Vec<ChunkFingerprint>)],
    ) -> io::Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        for (key, chunks) in entries {
            self.merge_chunks(&transaction, key, chunks)?;
        }
        transaction.commit().map_err(db_error)
    }

    fn mark_seen(&self, keys: &[FileFingerprint]) -> io::Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        // One statement per tile: a per-row update measured far slower.
        for chunk in keys.chunks(512) {
            let (sql, capacity) = crate::sql::batch::identity_batch(chunk.len(), true)
                .ok_or_else(|| invalid("invalid identity batch"))?;
            let mut values = Vec::with_capacity(chunk.len() * 2 + 1);
            values.push(rusqlite::types::Value::Integer(self.last_seen));
            for key in chunk {
                let parts = KeyParts::new(key);
                values.push(rusqlite::types::Value::Integer(parts.volume));
                values.push(rusqlite::types::Value::Blob(
                    KeyParts::file_bytes(key).to_vec(),
                ));
            }
            values.resize(1 + capacity * 2, rusqlite::types::Value::Null);
            crate::sql::METRICS
                .timed(crate::sql::index::QueryId::TreeMarkSeen, || {
                    transaction.prepare_cached(sql).and_then(|mut statement| {
                        statement.execute(rusqlite::params_from_iter(values.iter()))
                    })
                })
                .map_err(db_error)?;
        }
        transaction.commit().map_err(db_error)
    }
}

impl ContentHashCache for ChunkIndex {
    fn load_content_hash(&self, key: &FileFingerprint) -> io::Result<Option<[u8; 32]>> {
        let parts = KeyParts::new(key);
        let file = KeyParts::file_bytes(key);
        let connection = self.lock();
        let row = read_row(&connection, parts.volume, &file).map_err(db_error)?;
        Ok(row
            .filter(|row| row.parts == parts)
            .and_then(|row| digest_bytes(row.whole_hash.as_deref())))
    }

    fn load_content_hash_many(
        &self,
        keys: &[FileFingerprint],
    ) -> io::Result<Vec<Option<[u8; 32]>>> {
        let mut digests = vec![None; keys.len()];
        if keys.is_empty() {
            return Ok(digests);
        }
        let connection = self.lock();
        // Pairs per statement: 2 bind parameters each, well below the
        // SQLite limit while amortizing the query overhead.
        const PAIRS: usize = 512;
        for (slot, chunk) in digests.chunks_mut(PAIRS).zip(keys.chunks(PAIRS)) {
            let (sql, capacity) = crate::sql::batch::identity_batch(chunk.len(), false)
                .ok_or_else(|| invalid("invalid identity batch"))?;
            let mut values = Vec::with_capacity(chunk.len() * 2);
            for key in chunk {
                let parts = KeyParts::new(key);
                values.push(rusqlite::types::Value::Integer(parts.volume));
                values.push(rusqlite::types::Value::Blob(
                    KeyParts::file_bytes(key).to_vec(),
                ));
            }
            values.resize(capacity * 2, rusqlite::types::Value::Null);
            let mut statement = connection.prepare_cached(sql).map_err(db_error)?;
            let mut found = std::collections::HashMap::new();
            crate::sql::METRICS.timed(
                crate::sql::index::QueryId::FilesLoadHashesBatch,
                || -> io::Result<()> {
                    let rows = statement
                        .query_map(rusqlite::params_from_iter(values.iter()), |row| {
                            Ok((
                                KeyParts {
                                    volume: row.get(0)?,
                                    length: row.get(2)?,
                                    mtime_s: row.get(3)?,
                                    mtime_ns: row.get(4)?,
                                    ctime_s: row.get(5)?,
                                    ctime_ns: row.get(6)?,
                                },
                                row.get::<_, Vec<u8>>(1)?,
                                row.get::<_, Option<Vec<u8>>>(7)?,
                            ))
                        })
                        .map_err(db_error)?;
                    for row in rows {
                        let (parts, file, digest) = row.map_err(db_error)?;
                        found.insert((parts, file), digest_bytes(digest.as_deref()));
                    }
                    Ok(())
                },
            )?;
            for (slot, key) in slot.iter_mut().zip(chunk) {
                let parts = KeyParts::new(key);
                if let Some(digest) = found.get(&(parts, KeyParts::file_bytes(key).to_vec())) {
                    *slot = *digest;
                }
            }
        }
        Ok(digests)
    }

    fn store_content_hash(&self, key: &FileFingerprint, digest: [u8; 32]) -> io::Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        self.store_hashes(&transaction, &[(*key, digest)])?;
        transaction.commit().map_err(db_error)
    }

    fn store_content_hash_many(&self, entries: &[(FileFingerprint, [u8; 32])]) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock();
        let transaction = connection.transaction().map_err(db_error)?;
        self.store_hashes(&transaction, entries)?;
        transaction.commit().map_err(db_error)
    }

    fn mark_seen(&self, keys: &[FileFingerprint]) -> io::Result<()> {
        ChunkCache::mark_seen(self, keys)
    }
}

impl TreeCache for ChunkIndex {
    fn invalidate(&self) {
        self.mark_tree_history_lost();
    }

    fn trusted(&self) -> bool {
        self.tree_trusted()
    }

    fn lookup(&self, path: &Path) -> io::Result<Option<TreeEntry>> {
        if !self.tree_trusted() {
            return Ok(None);
        }
        let connection = self.lock();
        let row = read_tree_row(&connection, &path_bytes(path)).map_err(db_error)?;
        Ok(row.map(|row| TreeEntry {
            stamp: row.stamp,
            directory: row.directory,
            generation: row.generation,
        }))
    }

    fn has_dirty_below(&self, path: &Path) -> io::Result<bool> {
        if !self.tree_trusted() {
            return Ok(false);
        }
        let (prefix, upper) = subtree_range(path);
        let connection = self.lock();
        connection
            .query_registered(
                crate::sql::index::QueryId::TreeDirtyBelow,
                params![prefix, upper],
                |row| row.get(0),
            )
            .map_err(db_error)
    }

    fn record(&self, path: &Path, entry: &TreeEntry) -> io::Result<()> {
        self.record_many(std::slice::from_ref(&(path.to_path_buf(), entry.clone())))
    }

    fn record_many(&self, entries: &[(PathBuf, TreeEntry)]) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock();
        // One transaction per batch: without it every row is its own WAL
        // commit, which measured ~10x slower than the whole batch.
        let transaction = connection.transaction().map_err(db_error)?;
        upsert_tree_rows(&transaction, entries, self.last_seen)?;
        transaction.commit().map_err(db_error)
    }

    fn forget_subtree(&self, path: &Path) -> io::Result<u64> {
        ChunkIndex::forget_subtree(self, path)
    }

    fn visit_subtree(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf, &TreeEntry) -> bool,
    ) -> io::Result<bool> {
        ChunkIndex::visit_subtree(self, path, visit)
    }

    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Upserts a batch of tree observations in one implicit transaction.
fn upsert_tree_rows(
    connection: &Connection,
    entries: &[(PathBuf, TreeEntry)],
    last_seen: i64,
) -> io::Result<()> {
    let mut statement = connection
        .prepare_cached(crate::sql::index::TREE_UPSERT)
        .map_err(db_error)?;
    let mut settle = connection
        .prepare_cached(crate::sql::index::TREE_SETTLE)
        .map_err(db_error)?;
    for (path, entry) in entries {
        let Some(id) = entry.stamp.id else { continue };
        let encoded = path_bytes(path);
        let (mtime_s, mtime_ns) = time_parts(entry.stamp.modified);
        let (ctime_s, ctime_ns) = entry
            .stamp
            .change
            .map_or((None, None), |(s, n)| (Some(s), Some(n)));
        crate::sql::METRICS
            .timed(crate::sql::index::QueryId::TreeUpsert, || {
                statement.execute(params![
                    encoded,
                    id.volume as i64,
                    id.file.to_le_bytes().as_slice(),
                    if entry.directory {
                        TREE_KIND_DIRECTORY
                    } else {
                        TREE_KIND_FILE
                    },
                    entry.stamp.length as i64,
                    mtime_s,
                    mtime_ns,
                    ctime_s,
                    ctime_ns,
                    i64::from(entry.generation),
                    last_seen,
                ])
            })
            .map_err(db_error)?;
        // This path is now observed, so an older invalidation is settled.
        crate::sql::METRICS
            .timed(crate::sql::index::QueryId::TreeSettle, || {
                settle.execute(params![encoded])
            })
            .map_err(db_error)?;
    }
    Ok(())
}

impl Drop for ChunkIndex {
    fn drop(&mut self) {
        let Ok(connection) = self.connection.get_mut() else {
            return;
        };
        // Failure leaves the index unclean, forcing a check on the next open.
        if let Err(error) =
            connection.execute_registered(crate::sql::index::QueryId::FilesDropUpdate, [])
        {
            eprintln!("cannot mark fingerprint index clean: {error}");
        }
    }
}

/// Verify the SQLite application id without opening the database for writing.
fn owned_by_veliqo(path: &Path) -> bool {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(mut file) = options.open(path) else {
        return false;
    };
    let mut header = [0u8; 100];
    file.read_exact(&mut header).is_ok()
        && &header[..16] == b"SQLite format 3\0"
        && u32::from_be_bytes([header[68], header[69], header[70], header[71]])
            == APPLICATION_ID as u32
}

fn validate_index_path(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "fingerprint index path is a symlink",
        )),
        Ok(metadata) if !metadata.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "fingerprint index path is not a regular file",
        )),
        Ok(_metadata) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if _metadata.nlink() != 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "fingerprint index must not have hard links",
                    ));
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

// SQLite can return BUSY immediately when concurrent connections switch a
// new database to WAL mode, even with a busy timeout configured.
fn open_configured_with_retry(
    path: &Path,
    config: &IndexConfig,
    chunk_params: u64,
) -> io::Result<Connection> {
    let start = Instant::now();
    let mut delay = Duration::from_millis(1);
    loop {
        match open_configured(path, config, chunk_params) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = config.busy_timeout.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(delay.min(remaining));
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn open_configured(path: &Path, config: &IndexConfig, chunk_params: u64) -> io::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let connection = Connection::open_with_flags(path, flags).map_err(|error| {
        io::Error::new(
            error_kind(&error),
            format!("cannot open fingerprint index {}: {error}", path.display()),
        )
    })?;
    connection.set_prepared_statement_cache_capacity(64);
    // Read the ownership header and schema in one snapshot. Another process
    // may be initializing or migrating the database at the same time.
    let header = Transaction::new_unchecked(&connection, rusqlite::TransactionBehavior::Deferred)
        .map_err(db_error)?;
    let application_id: i64 = header
        .query_row(
            crate::sql::statements::FILES_OPEN_CONFIGURED_PRAGMA,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let version: i64 = header
        .query_row(
            crate::sql::statements::FILES_OPEN_CONFIGURED_PRAGMA_2,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let tables: i64 = header
        .query_registered(
            crate::sql::index::QueryId::FilesOpenConfiguredSelect,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    header.commit().map_err(db_error)?;
    let owned = application_id == APPLICATION_ID;
    let empty = application_id == 0 && version == 0 && tables == 0;
    if !(empty || (owned && (MIN_SCHEMA_VERSION..=SCHEMA_VERSION).contains(&version))) {
        return Err(invalid("foreign or unsupported fingerprint index"));
    }
    connection
        .busy_timeout(config.busy_timeout)
        .map_err(db_error)?;
    connection
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(db_error)?;
    connection
        .pragma_update(None, "cache_size", -i64::from(config.memory_kib))
        .map_err(db_error)?;
    connection
        .pragma_update(None, "mmap_size", config.mmap_bytes as i64)
        .map_err(db_error)?;
    connection
        // Large sorts and migrations may spill to disk instead of retaining
        // an unbounded temporary database in memory.
        .pragma_update(None, "temp_store", "FILE")
        .map_err(db_error)?;
    connection
        .query_row(
            crate::sql::statements::FILES_OPEN_CONFIGURED_PRAGMA_3,
            [],
            |row| row.get::<_, String>(0),
        )
        .map_err(db_error)?;

    if version == 0 {
        initialize(&connection, chunk_params)?;
        // Persist the header (application id) into the main database file so
        // ownership is provable even if a later open cannot parse the schema.
        connection
            .query_row(crate::sql::statements::FILES_CHECKPOINT_PRAGMA, [], |_| {
                Ok(())
            })
            .map_err(db_error)?;
    } else if version < SCHEMA_VERSION {
        migrate(&connection, version)?;
    }
    configure_chunk_parameters(&connection, chunk_params as i64)?;

    let clean: Option<i64> = connection
        .query_registered(
            crate::sql::index::QueryId::FilesOpenConfiguredSelect2,
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)?;
    if clean != Some(1) {
        // The previous owner may have crashed: verify before trusting it.
        let mut statement = connection
            .prepare(crate::sql::statements::FILES_OPEN_CONFIGURED_PRAGMA_4)
            .map_err(|error| {
                io::Error::new(
                    error_kind(&error),
                    format!("fingerprint index check: {error}"),
                )
            })?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_error)?;
        for row in rows {
            let message = row.map_err(db_error)?;
            if message != "ok" {
                return Err(invalid("fingerprint index failed its consistency check"));
            }
        }
    }
    connection
        .execute_registered(crate::sql::index::QueryId::FilesOpenConfiguredUpdate2, [])
        .map_err(db_error)?;
    Ok(connection)
}

fn error_kind(error: &rusqlite::Error) -> io::ErrorKind {
    match error {
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            io::ErrorKind::WouldBlock
        }
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ) =>
        {
            io::ErrorKind::InvalidData
        }
        _ => io::ErrorKind::Other,
    }
}

fn initialize(connection: &Connection, _chunk_params: u64) -> io::Result<()> {
    connection
        .execute_batch(crate::sql::index::AUTO_VACUUM)
        .map_err(db_error)?;
    // The complete schema and its ownership header become visible together.
    let transaction =
        Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
    let version: i64 = transaction
        .query_registered(
            crate::sql::index::QueryId::FilesOpenConfiguredPragma2,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let application: i64 = transaction
        .query_registered(
            crate::sql::index::QueryId::FilesOpenConfiguredPragma,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if version == SCHEMA_VERSION && application == APPLICATION_ID {
        return Ok(());
    }
    if version != 0 || application != 0 {
        return Err(invalid("index changed during initialization"));
    }
    let tables: i64 = transaction
        .query_registered(
            crate::sql::index::QueryId::FilesOpenConfiguredSelect,
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if tables != 0 {
        return Err(invalid("foreign index during initialization"));
    }
    for schema in [
        crate::sql::index::BASE_SCHEMA,
        FILE_SEEN,
        TREE_TABLES,
        CHUNK_PAGES,
        ACCESS_PROFILES,
        performance::TABLES,
        plans::TABLES,
        plans::GROUP_TABLES,
        plans::MERKLE_TABLES,
        crate::sql::index::CHUNK_PARAMETERS,
        crate::sql::index::FINALIZE_SCHEMA,
    ] {
        transaction.execute_batch(schema).map_err(db_error)?;
    }
    transaction.commit().map_err(db_error)
}

/// The directory tree and volume identity tables, shared by fresh databases
/// and the v1 migration.
const TREE_TABLES: &str = include_str!("../sql/index/schema/tree.sql");

const CHUNK_PAGES: &str = include_str!("../sql/index/schema/chunk_pages.sql");

const FILE_SEEN: &str = include_str!("../sql/index/schema/file_seen.sql");

// Restore the pre-v11 layout when tests construct older database fixtures.
#[cfg(test)]
fn remove_retention_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "DROP TRIGGER files_seen_insert;
         DROP TRIGGER files_seen_update;
         DROP TRIGGER files_seen_delete;
         DROP TABLE file_seen;
         CREATE INDEX files_seen ON files(last_seen);",
    )
}

const ACCESS_PROFILES: &str = include_str!("../sql/index/schema/access_profiles.sql");

/// Migrates an older owned schema in place. Each step is one transaction, so a
/// crash leaves the previous version intact and the next open retries.
fn migrate(connection: &Connection, from: i64) -> io::Result<()> {
    // Each version is committed atomically. A failed step rolls back on drop.
    for version in (from + 1)..=SCHEMA_VERSION {
        let transaction =
            Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)
                .map_err(db_error)?;
        let current: i64 = transaction
            .query_registered(
                crate::sql::index::QueryId::FilesOpenConfiguredPragma2,
                [],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        let application: i64 = transaction
            .query_registered(
                crate::sql::index::QueryId::FilesOpenConfiguredPragma,
                [],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if application != APPLICATION_ID || current < version - 1 || current > SCHEMA_VERSION {
            return Err(invalid("index changed during migration"));
        }
        if current >= version {
            continue;
        }
        let scripts: &[&str] = match version {
            2 => &[
                crate::sql::index::MIGRATE_GENERATION,
                TREE_TABLES,
                crate::sql::index::VERSION_2,
            ],
            3 => &[CHUNK_PAGES, crate::sql::index::VERSION_3],
            4 => &[ACCESS_PROFILES, crate::sql::index::VERSION_4],
            5 => &[performance::LEGACY_TABLES, crate::sql::index::VERSION_5],
            6 => &[plans::TABLES, crate::sql::index::VERSION_6],
            7 => &[
                performance::MIGRATE,
                performance::TABLES,
                performance::COPY_LEGACY,
                crate::sql::index::VERSION_7,
            ],
            8 => &[
                crate::sql::index::CHUNK_PARAMETERS,
                crate::sql::index::VERSION_8,
            ],
            9 => &[plans::GROUP_TABLES, plans::GROUP_MIGRATION],
            10 => &[plans::MERKLE_TABLES, plans::MERKLE_MIGRATION],
            11 => &[
                FILE_SEEN,
                include_str!("../sql/index/migrations/version_11.sql"),
            ],
            _ => return Err(invalid("unsupported index migration")),
        };
        for script in scripts {
            transaction.execute_batch(script).map_err(db_error)?;
        }
        transaction.commit().map_err(db_error)?;
    }
    Ok(())
}

/// Avoid a full files-table update on every open. Triggers mark the state
/// mixed when another connection writes with different parameters.
fn configure_chunk_parameters(connection: &Connection, params_value: i64) -> io::Result<()> {
    use crate::sql::index::QueryId;
    let state = |db: &Connection| -> rusqlite::Result<(Option<i64>, Option<i64>)> {
        crate::sql::typed::query::<crate::sql::typed::ChunkParameters>(db, ())
    };
    if state(connection).map_err(db_error)? == (Some(params_value), Some(0)) {
        return Ok(());
    }
    let transaction =
        Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
    if state(&transaction).map_err(db_error)? != (Some(params_value), Some(0)) {
        transaction
            .execute_registered(QueryId::FilesOpenConfiguredUpdate, [params_value])
            .map_err(db_error)?;
        transaction
            .execute_registered(QueryId::FilesChunkParamsRecord, [params_value])
            .map_err(db_error)?;
    }
    transaction.commit().map_err(db_error)
}

fn begin_run(connection: &Connection) -> rusqlite::Result<i64> {
    connection.execute_registered(crate::sql::index::QueryId::FilesBeginRunUpdate, [])?;
    connection.query_registered(crate::sql::index::QueryId::FilesBeginRunSelect, [], |row| {
        row.get(0)
    })
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
