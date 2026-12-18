//! Bounded, disposable fingerprints for candidate discovery. A hit never proves equality.
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8] = b"veliqo-fp-v1\n";
const RECORD_BYTES: usize = 88;
const MAX_ENTRIES: usize = 250_000;
const HEADER_BYTES: usize = 32 + MAGIC.len();
const MAX_BYTES: usize = HEADER_BYTES + RECORD_BYTES * MAX_ENTRIES;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// The identity and change markers observed by the native backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FingerprintKey {
    /// Device identifier of the observed file.
    pub dev: u32,
    /// Inode number of the observed file.
    pub ino: u64,
    /// File size in bytes.
    pub size: u64,
    /// Change time used to invalidate stale fingerprints.
    pub ctime: (i64, i64),
    /// Last observed modification time.
    pub mtime: (i64, i64),
    /// Filesystem or index generation used to detect stale observations.
    pub generation: u32,
}

#[derive(Default)]
struct Entries {
    loaded: HashMap<FingerprintKey, [u8; 32]>,
    used: HashMap<FingerprintKey, [u8; 32]>,
}

/// Entries used during this run replace the previous index on save.
/// A malformed index is rejected so the caller can fall back to hashing.
pub struct FingerprintIndex {
    path: Option<PathBuf>,
    entries: Mutex<Entries>,
}

impl FingerprintIndex {
    /// Open the fingerprint index at the optional path, returning an error if it cannot be loaded.
    pub fn load(path: Option<PathBuf>) -> io::Result<Self> {
        let loaded = match path.as_deref().map(read_index) {
            Some(Ok(entries)) => entries,
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => HashMap::new(),
            Some(Err(error)) => return Err(error),
            None => HashMap::new(),
        };
        Ok(Self {
            path,
            entries: Mutex::new(Entries {
                loaded,
                ..Entries::default()
            }),
        })
    }

    /// Use only after opening and revalidating the file's native identity.
    pub fn get(&self, key: FingerprintKey) -> Option<[u8; 32]> {
        if key.generation == 0 {
            return None;
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let digest = entries
            .used
            .get(&key)
            .or_else(|| entries.loaded.get(&key))
            .copied()?;
        if entries.used.len() < MAX_ENTRIES {
            entries.used.insert(key, digest);
        }
        Some(digest)
    }

    /// Record only a full hash read between two successful identity checks.
    pub fn insert(&self, key: FingerprintKey, digest: [u8; 32]) {
        if key.generation == 0 {
            return;
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.used.len() < MAX_ENTRIES {
            entries.used.insert(key, digest);
        }
    }

    /// Atomically replace the index. Losing this cache only costs hashing time.
    pub fn save(self) -> io::Result<()> {
        let Some(path) = self.path else { return Ok(()) };
        let entries = self
            .entries
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .used;
        if entries.is_empty() {
            return Ok(());
        }
        let mut records: Vec<_> = entries.into_iter().collect();
        records.sort_unstable_by_key(|(key, _)| *key);
        let mut payload = Vec::with_capacity(records.len() * RECORD_BYTES);
        for (key, digest) in records {
            payload.extend_from_slice(&key.dev.to_le_bytes());
            payload.extend_from_slice(&key.ino.to_le_bytes());
            payload.extend_from_slice(&key.size.to_le_bytes());
            for value in [key.ctime.0, key.ctime.1, key.mtime.0, key.mtime.1] {
                payload.extend_from_slice(&value.to_le_bytes());
            }
            payload.extend_from_slice(&key.generation.to_le_bytes());
            payload.extend_from_slice(&digest);
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "index has no parent"))?;
        std::fs::create_dir_all(parent)?;
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp-{}-{sequence}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        let result = (|| {
            file.write_all(MAGIC)?;
            file.write_all(blake3::hash(&payload).as_bytes())?;
            file.write_all(&payload)?;
            file.sync_all()?;
            std::fs::rename(&tmp, &path)
        })();
        result.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "index write failed (temporary file {}): {error}",
                    tmp.display()
                ),
            )
        })
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid fingerprint index")
}

fn read_index(path: &Path) -> io::Result<HashMap<FingerprintKey, [u8; 32]>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() < HEADER_BYTES || bytes.len() > MAX_BYTES || !bytes.starts_with(MAGIC) {
        return Err(invalid());
    }
    let payload = &bytes[HEADER_BYTES..];
    if !payload.len().is_multiple_of(RECORD_BYTES)
        || blake3::hash(payload).as_bytes() != &bytes[MAGIC.len()..HEADER_BYTES]
    {
        return Err(invalid());
    }
    let mut entries = HashMap::new();
    for record in payload.as_chunks::<RECORD_BYTES>().0 {
        let u32_at = |offset: usize| -> io::Result<u32> {
            Ok(u32::from_le_bytes(
                record[offset..offset + 4]
                    .try_into()
                    .map_err(|_| invalid())?,
            ))
        };
        let u64_at = |offset: usize| -> io::Result<u64> {
            Ok(u64::from_le_bytes(
                record[offset..offset + 8]
                    .try_into()
                    .map_err(|_| invalid())?,
            ))
        };
        let key = FingerprintKey {
            dev: u32_at(0)?,
            ino: u64_at(4)?,
            size: u64_at(12)?,
            ctime: (u64_at(20)? as i64, u64_at(28)? as i64),
            mtime: (u64_at(36)? as i64, u64_at(44)? as i64),
            generation: u32_at(52)?,
        };
        let digest = record[56..88].try_into().map_err(|_| invalid())?;
        if key.generation == 0 || entries.insert(key, digest).is_some() {
            return Err(invalid());
        }
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "fingerprints_tests.rs"]
mod tests;
