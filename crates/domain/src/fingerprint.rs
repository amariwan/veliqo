//! Contracts for durable fingerprint caches shared by planning and persistence.
//!
//! A fingerprint is an optimization hint, never proof of file equality. It is
//! valid only for the exact identity and change evidence it was recorded with,
//! and every mutation still requires native comparison and identity checks.

use crate::filesystem::{FileId, FileStamp};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Splits a timestamp into Unix seconds and nanoseconds.
///
/// Times before the epoch use floor semantics so that every `SystemTime`
/// round-trips exactly through its parts.
pub fn unix_parts(time: SystemTime) -> (i64, i64) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => (
            duration.as_secs() as i64,
            i64::from(duration.subsec_nanos()),
        ),
        Err(error) => {
            let duration = error.duration();
            let mut seconds = -(duration.as_secs() as i64);
            let mut nanos = -(i64::from(duration.subsec_nanos()));
            if nanos < 0 {
                nanos += 1_000_000_000;
                seconds -= 1;
            }
            (seconds, nanos)
        }
    }
}

/// Identity and change evidence that a cached fingerprint belongs to.
///
/// The key deliberately contains no path: a rename keeps the same identity and
/// therefore keeps its cached work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileFingerprint {
    /// Volume and file identity of the observed file.
    pub id: FileId,
    /// Length in bytes.
    pub length: u64,
    /// Last observed modification time, when available.
    pub modified: Option<(i64, i64)>,
    /// Observed change time components, when available.
    pub change: Option<(i64, i64)>,
}

impl FileFingerprint {
    /// Derives a cache key from a scanned stamp.
    ///
    /// Entries without a stable file identity cannot be cached, because two
    /// different files could otherwise collide on size and timestamps alone.
    pub fn from_stamp(stamp: &FileStamp) -> Option<Self> {
        stamp.modified?;
        stamp.change?;
        Some(Self {
            id: stamp.id?,
            length: stamp.length,
            modified: stamp.modified.map(unix_parts),
            change: stamp.change,
        })
    }
}

/// One content-defined chunk digest inside a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkFingerprint {
    /// Starting byte offset in the file.
    pub offset: u64,
    /// Length in bytes.
    pub length: u32,
    /// BLAKE3 digest of the chunk contents.
    pub hash: [u8; 32],
}

impl ChunkFingerprint {
    /// Return the exclusive end offset of this fingerprint.
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(u64::from(self.length))
    }
}

/// A producer that streams chunk fingerprints into a fallible sink.
pub type ChunkProducer<'a> =
    dyn FnMut(&mut dyn FnMut(ChunkFingerprint) -> io::Result<()>) -> io::Result<()> + 'a;

/// Durable cache of per-file chunk fingerprints.
///
/// Implementations must treat every entry as untrusted: a caller validates
/// that cached chunks cover the file contiguously before using them, and the
/// native mutation backend still compares contents.
pub trait ChunkCache: Send + Sync {
    /// Load cached chunk descriptors for the requested file.
    fn load_chunks(&self, key: &FileFingerprint) -> io::Result<Option<Vec<ChunkFingerprint>>>;

    /// Implementations should enforce the limit before allocating a payload.
    fn load_chunks_bounded(
        &self,
        key: &FileFingerprint,
        limit: usize,
    ) -> io::Result<Option<Vec<ChunkFingerprint>>> {
        Ok(self
            .load_chunks(key)?
            .filter(|chunks| chunks.len() <= limit))
    }

    /// Loads bounded fingerprints in request order. Backends may use one
    /// snapshot and a batched query; each result must respect its own limit.
    fn load_chunks_many_bounded(
        &self,
        keys: &[(FileFingerprint, usize)],
    ) -> io::Result<Vec<Option<Vec<ChunkFingerprint>>>> {
        keys.iter()
            .map(|(key, limit)| self.load_chunks_bounded(key, *limit))
            .collect()
    }

    /// Store chunk descriptors for the observed file.
    fn store_chunks(&self, key: &FileFingerprint, chunks: &[ChunkFingerprint]) -> io::Result<()>;

    /// Visit a complete fingerprint in bounded pages. `false` means unavailable.
    /// The caller must validate coverage and discard all observations on error.
    fn visit_chunks(
        &self,
        _key: &FileFingerprint,
        _visit: &mut dyn FnMut(&[ChunkFingerprint]) -> io::Result<()>,
    ) -> io::Result<bool> {
        Ok(false)
    }

    /// Store a streamed fingerprint atomically. The producer must finish its
    /// identity checks before returning success. `false` means unsupported.
    fn store_chunks_stream(
        &self,
        _key: &FileFingerprint,
        _produce: &mut ChunkProducer<'_>,
    ) -> io::Result<bool> {
        Ok(false)
    }

    /// Stores several files at once so a backend can use one transaction.
    fn store_chunks_many(
        &self,
        entries: &[(FileFingerprint, Vec<ChunkFingerprint>)],
    ) -> io::Result<()> {
        for (key, chunks) in entries {
            self.store_chunks(key, chunks)?;
        }
        Ok(())
    }

    /// Refreshes retention for entries that were read but not rewritten.
    fn mark_seen(&self, _keys: &[FileFingerprint]) -> io::Result<()> {
        Ok(())
    }
}

/// Durable cache of whole-file BLAKE3 digests.
///
/// A hit only avoids rehashing; duplicate groups formed from it are still
/// verified by the mutation backend.
pub trait ContentHashCache: Send + Sync {
    /// Load a cached whole-file digest for the observed file.
    fn load_content_hash(&self, key: &FileFingerprint) -> io::Result<Option<[u8; 32]>>;

    /// Loads several digests at once so a backend can use one query instead
    /// of one round-trip per file. The result is parallel to `keys`.
    fn load_content_hash_many(
        &self,
        keys: &[FileFingerprint],
    ) -> io::Result<Vec<Option<[u8; 32]>>> {
        keys.iter().map(|key| self.load_content_hash(key)).collect()
    }

    /// Store the whole-file digest for the observed file.
    fn store_content_hash(&self, key: &FileFingerprint, digest: [u8; 32]) -> io::Result<()>;

    /// Stores several digests at once so a backend can use one transaction.
    fn store_content_hash_many(&self, entries: &[(FileFingerprint, [u8; 32])]) -> io::Result<()> {
        for (key, digest) in entries {
            self.store_content_hash(key, *digest)?;
        }
        Ok(())
    }

    /// Refreshes retention for entries that were read but not rewritten.
    fn mark_seen(&self, _keys: &[FileFingerprint]) -> io::Result<()> {
        Ok(())
    }
}

/// One persisted path in the directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// Identity and metadata recorded for the entry.
    pub stamp: FileStamp,
    /// Whether the entry is a directory.
    pub directory: bool,
    /// Inode generation where the platform exposes one, otherwise zero.
    pub generation: u32,
}

impl TreeEntry {
    /// Construct a tree entry for a regular file with the supplied stamp.
    pub fn file(stamp: FileStamp) -> Self {
        Self {
            stamp,
            directory: false,
            generation: 0,
        }
    }

    /// Construct a tree entry for a directory with the supplied stamp.
    pub fn directory(stamp: FileStamp) -> Self {
        Self {
            stamp,
            directory: true,
            generation: 0,
        }
    }
}

/// Durable path to identity map that lets a later scan skip unchanged work.
///
/// A cached entry is a hint: it describes an earlier observation and may be
/// stale. Callers must only consult it when a change watcher covered the whole
/// interval since it was recorded, and every mutation still revalidates the
/// file through the native backend.
pub trait TreeCache: Send + Sync {
    /// Marks all cached tree observations unusable until a complete scan is certified.
    /// A failed or interrupted recording must never be treated as a complete tree.
    fn invalidate(&self);

    /// Whether this cache currently holds a tree that a change watcher kept
    /// up to date. When false every lookup must return `None`.
    fn trusted(&self) -> bool;

    /// A previously recorded entry for an unchanged path.
    fn lookup(&self, path: &Path) -> io::Result<Option<TreeEntry>>;

    /// Whether any path below `path` was marked as needing a fresh walk.
    /// Streaming must not be used when it returns true.
    fn has_dirty_below(&self, _path: &Path) -> io::Result<bool> {
        Ok(false)
    }

    /// Record the entry at the supplied path. Implementations return I/O errors to the caller.
    fn record(&self, path: &Path, entry: &TreeEntry) -> io::Result<()>;

    /// Records several observations in one batch. Implementations may buffer.
    fn record_many(&self, entries: &[(PathBuf, TreeEntry)]) -> io::Result<()> {
        for (path, entry) in entries {
            self.record(path, entry)?;
        }
        Ok(())
    }

    /// Drops a path and everything below it. Returns the removed entry count.
    fn forget_subtree(&self, _path: &Path) -> io::Result<u64> {
        Ok(0)
    }

    /// Streams every recorded entry below `path`, files and directories.
    ///
    /// The visitor returns `false` to stop early. Returns `false` if this
    /// cache cannot stream a subtree.
    fn visit_subtree(
        &self,
        _path: &Path,
        _visit: &mut dyn FnMut(PathBuf, &TreeEntry) -> bool,
    ) -> io::Result<bool> {
        Ok(false)
    }

    /// Makes buffered records durable.
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "fingerprint_tests.rs"]
mod tests;
