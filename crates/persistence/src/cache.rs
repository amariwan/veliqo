use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &[u8; 15] = b"veliqo-incomp-1";
const RECORD: usize = 4 + 8 + 8 + 8 + 8 + 4;
const KEEP_DAYS: u32 = 60;
// Bound memory use when reading a damaged or unexpectedly large cache.
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const HEADER_BYTES: usize = MAGIC.len() + 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
/// Identity used to cache a failed compression opportunity.
pub struct IncompressibleKey {
    /// Device identifier of the observed file.
    pub dev: u32,
    /// Inode number of the observed file.
    pub ino: u64,
    /// Seconds component of the change timestamp.
    pub ctime_sec: i64,
    /// Nanoseconds component of the change timestamp.
    pub ctime_nsec: i64,
    /// File size in bytes.
    pub size: u64,
}

/// Cache of files previously found unsuitable for compression.
pub struct IncompressibleCache {
    path: Option<PathBuf>,
    settings: u64,
    entries: HashMap<IncompressibleKey, u32>,
    load_error: Option<io::Error>,
    seen: Mutex<Vec<IncompressibleKey>>,
    added: Mutex<Vec<IncompressibleKey>>,
}

fn today() -> u32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    (secs / 86400) as u32
}

/// Platform-default cache path for the incompressible-file cache.
/// - macOS: `~/Library/Caches/veliqo/incompressible`
/// - Linux: `$XDG_CACHE_HOME/veliqo/incompressible` or `~/.cache/veliqo/incompressible`
/// - Windows: `%LOCALAPPDATA%\veliqo\cache\incompressible`
pub fn default_cache_path() -> Option<PathBuf> {
    // Isolate benchmark and test state, or choose a custom cache location.
    if let Some(directory) = std::env::var_os("VELIQO_CACHE_DIR") {
        return Some(PathBuf::from(directory).join("incompressible"));
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Caches/veliqo/incompressible"))
    }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("XDG_CACHE_HOME")
            .map(|path| PathBuf::from(path).join("veliqo/incompressible"))
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".cache/veliqo/incompressible"))
            })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA").map(|h| {
            PathBuf::from(h)
                .join("veliqo")
                .join("cache")
                .join("incompressible")
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/veliqo/incompressible"))
    }
}

impl IncompressibleCache {
    /// Load the optional cache for these settings. A read error is retained and prevents a later save from overwriting the cache.
    pub fn load(path: Option<PathBuf>, settings: u64) -> Self {
        let (entries, load_error) = match path.as_deref().map(|p| read(p, settings)) {
            Some(Ok(entries)) => (entries, None),
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => (HashMap::new(), None),
            Some(Err(error)) => {
                let error = io::Error::new(error.kind(), format!("cache read failed: {error}"));
                (HashMap::new(), Some(error))
            }
            None => (HashMap::new(), None),
        };
        Self {
            path,
            settings,
            entries,
            load_error,
            seen: Mutex::default(),
            added: Mutex::default(),
        }
    }

    /// A failed read prevents saving over the existing cache.
    pub fn load_error(&self) -> Option<&io::Error> {
        self.load_error.as_ref()
    }
    /// Check whether the collection contains the supplied value.
    pub fn contains(&self, key: IncompressibleKey) -> bool {
        let hit = self.entries.contains_key(&key);
        if hit {
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(key);
        }
        hit
    }
    /// Insert the supplied value into the collection.
    pub fn insert(&self, key: IncompressibleKey) {
        self.added
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(key);
    }
    /// Persist observed and added entries. Returns a retained load error rather than overwriting an unreadable cache.
    pub fn save(self) -> io::Result<()> {
        if let Some(error) = self.load_error {
            return Err(error);
        }
        let Some(path) = self.path else {
            return Ok(());
        };
        let today = today();
        let mut entries = self.entries;
        let seen = self.seen.into_inner().unwrap_or_else(|p| p.into_inner());
        let added = self.added.into_inner().unwrap_or_else(|p| p.into_inner());
        for key in seen.into_iter().chain(added) {
            entries.insert(key, today);
        }
        entries.retain(|_, day| today.saturating_sub(*day) <= KEEP_DAYS);
        let capacity = entries
            .len()
            .checked_mul(RECORD)
            .and_then(|n| n.checked_add(HEADER_BYTES))
            .filter(|&n| n <= MAX_CACHE_BYTES)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "cache exceeds size limit")
            })?;
        let mut buf = Vec::with_capacity(capacity);
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&self.settings.to_le_bytes());
        for (k, day) in entries {
            buf.extend_from_slice(&encode_record(k, day));
        }
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "cache path has no parent directory",
            )
        })?;
        std::fs::create_dir_all(parent)?;
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        let mut file = open_new_no_follow(&tmp)?;
        let write_result: io::Result<()> = (|| {
            file.write_all(&buf)?;
            file.sync_all()?;
            std::fs::rename(&tmp, &path)?;
            // The rename is only durable once the directory is synced.
            crate::journal::sync_directory(parent)?;
            Ok(())
        })();
        if let Err(error) = write_result {
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "cache write failed; temporary file {} may remain: {error}",
                    tmp.display()
                ),
            ));
        }
        Ok(())
    }
}

fn open_new_no_follow(path: &Path) -> io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Refuse to follow a pre-existing symlink at the temp path.
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    // On Windows create_new(true) already fails if the name exists; symlink-follow
    // semantics differ and O_NOFOLLOW is not available.
    opts.open(path)
}

fn read(path: &Path, settings: u64) -> io::Result<HashMap<IncompressibleKey, u32>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_CACHE_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cache is not a regular file or exceeds size limit",
        ));
    }
    let mut buf = Vec::new();
    file.take(MAX_CACHE_BYTES as u64 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > MAX_CACHE_BYTES
        || buf.len() < HEADER_BYTES
        || !buf.starts_with(MAGIC)
        || !(buf.len() - HEADER_BYTES).is_multiple_of(RECORD)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid cache format",
        ));
    }
    if buf[MAGIC.len()..HEADER_BYTES] != settings.to_le_bytes() {
        return Ok(HashMap::new());
    }
    let (records, _) = buf[HEADER_BYTES..].as_chunks::<RECORD>();
    Ok(records.iter().copied().map(decode_record).collect())
}

fn encode_record(key: IncompressibleKey, day: u32) -> [u8; RECORD] {
    let mut out = [0u8; RECORD];
    out[0..4].copy_from_slice(&key.dev.to_le_bytes());
    out[4..12].copy_from_slice(&key.ino.to_le_bytes());
    out[12..20].copy_from_slice(&key.ctime_sec.to_le_bytes());
    out[20..28].copy_from_slice(&key.ctime_nsec.to_le_bytes());
    out[28..36].copy_from_slice(&key.size.to_le_bytes());
    out[36..40].copy_from_slice(&day.to_le_bytes());
    out
}

fn decode_record(r: [u8; RECORD]) -> (IncompressibleKey, u32) {
    let u64_at = |i: usize| -> u64 {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&r[i..i + 8]);
        u64::from_le_bytes(bytes)
    };
    let u32_at = |i: usize| -> u32 {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&r[i..i + 4]);
        u32::from_le_bytes(bytes)
    };
    let key = IncompressibleKey {
        dev: u32_at(0),
        ino: u64_at(4),
        ctime_sec: u64_at(12) as i64,
        ctime_nsec: u64_at(20) as i64,
        size: u64_at(28),
    };
    (key, u32_at(36))
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Every cache record decodes back to the exact key and day it encoded,
    /// for all field values. This is the on-disk format's round-trip contract.
    #[kani::proof]
    fn cache_records_round_trip() {
        let key = IncompressibleKey {
            dev: kani::any(),
            ino: kani::any(),
            ctime_sec: kani::any(),
            ctime_nsec: kani::any(),
            size: kani::any(),
        };
        let day: u32 = kani::any();
        let (decoded, decoded_day) = decode_record(encode_record(key, day));
        assert_eq!(decoded.dev, key.dev);
        assert_eq!(decoded.ino, key.ino);
        assert_eq!(decoded.ctime_sec, key.ctime_sec);
        assert_eq!(decoded.ctime_nsec, key.ctime_nsec);
        assert_eq!(decoded.size, key.size);
        assert_eq!(decoded_day, day);
    }
}
