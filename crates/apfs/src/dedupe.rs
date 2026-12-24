//! Finding files with identical content and replacing them with APFS clones of one copy.

use crate::replace::{self, DirFd, Identity, Meta, Replaced, Tmp};
use crate::scan::{File, Scan};
use crate::sys;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use veliqo_persistence::{FingerprintIndex, FingerprintKey};

/// Bytes at each end of a file that are compared before the whole file. Files of the same size
/// with different content mostly differ there already (headers, code signatures), which saves
/// reading them whole.
const END: u64 = 4 * 1024;

/// Indices into `Scan::files` of files that share one data stream (pure APFS clones), or a single file.
pub type Family = Vec<usize>;

/// Families whose files all have the same content.
pub type ContentGroup = Vec<Family>;

/// What comparing files has read so far.
#[derive(Debug)]
pub struct Hashed {
    /// Number of files observed.
    pub files: AtomicU64,
    /// Total bytes read for content comparison.
    pub bytes: AtomicU64,
    /// Hash attempts that could not safely read the scanned file.
    pub errors: AtomicU64,
    /// Full hashes reused after native identity validation.
    pub fingerprint_hits: AtomicU64,
    cache_hint_errors: AtomicU64,
    budget: Option<veliqo_domain::budget::Budget>,
}

impl Default for Hashed {
    fn default() -> Self {
        Self {
            files: AtomicU64::default(),
            bytes: AtomicU64::default(),
            errors: AtomicU64::default(),
            fingerprint_hits: AtomicU64::default(),
            cache_hint_errors: AtomicU64::default(),
            budget: veliqo_domain::budget::Budget::new(8 * 1024 * 1024, 4).ok(),
        }
    }
}

impl Hashed {
    pub(crate) fn set_budget(&mut self, memory: u64, reads: u64) {
        self.budget = veliqo_domain::budget::Budget::new(memory, reads)
            .ok()
            .filter(|_| memory >= veliqo_domain::optimization::MIN_HASH_MEMORY_BYTES);
    }
}

/// Which bytes of a file to hash.
#[derive(Clone, Copy)]
enum Part {
    /// The first and the last `END` bytes.
    Ends,
    All,
}

/// Hashes `part` of `f`, if the file is unchanged since the scan.
fn hash(
    scan: &Scan,
    f: &File,
    part: Part,
    hashed: &Hashed,
    index: Option<&FingerprintIndex>,
    plan_hint: Option<[u8; 32]>,
) -> io::Result<[u8; 32]> {
    let fd = sys::open(
        &scan.path(f),
        libc::O_RDONLY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK,
    )?;
    replace::unchanged_file(&fd, f)?;
    // A stored plan is a hint only. The open descriptor must still match
    // the scan, and the replacement independently compares actual bytes.
    if let Some(digest) = plan_hint
        && (matches!(part, Part::All) || f.size <= 2 * END)
    {
        hashed.fingerprint_hits.fetch_add(1, Ordering::Relaxed);
        return Ok(digest);
    }
    let key = FingerprintKey {
        dev: f.dev,
        ino: f.ino,
        size: f.size,
        ctime: (f.ctime.sec, f.ctime.nsec),
        mtime: (f.mtime.sec, f.mtime.nsec),
        generation: f.generation,
    };
    if matches!(part, Part::All)
        && let Some(digest) = index.and_then(|index| index.get(key))
    {
        replace::unchanged_file(&fd, f)?;
        hashed.fingerprint_hits.fetch_add(1, Ordering::Relaxed);
        return Ok(digest);
    }
    // This is an optional cache hint. Report the first failure without interrupting hashing.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_NOCACHE, 1) } < 0 {
        let error = io::Error::last_os_error();
        if hashed.cache_hint_errors.fetch_add(1, Ordering::Relaxed) == 0 {
            eprintln!("warning: cannot disable filesystem caching while hashing: {error}");
        }
    }
    let ranges = match part {
        Part::Ends if f.size > 2 * END => vec![(0, END), (f.size - END, f.size)],
        _ => vec![(0, f.size)],
    };
    let mut hasher = blake3::Hasher::new();
    let longest = ranges
        .iter()
        .map(|(start, end)| end - start)
        .max()
        .unwrap_or(0);
    let budget = hashed
        .budget
        .as_ref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid hashing budget"))?;
    let buffer_size = longest.min(1 << 20).min(budget.memory_limit());
    let _memory = if buffer_size == 0 {
        None
    } else {
        Some(budget.reserve_memory(buffer_size, &|| false)?)
    };
    let mut buf = vec![0u8; buffer_size as usize];
    for (start, end) in ranges {
        let mut offset = start;
        while offset < end {
            let want = ((end - offset) as usize).min(buf.len());
            let _read = budget.reserve_read(&|| false)?;
            let n = unsafe {
                libc::pread(fd.as_raw_fd(), buf.as_mut_ptr().cast(), want, offset as i64)
            };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "file ended while hashing",
                ));
            }
            hasher.update(&buf[..n as usize]);
            offset += n as u64;
            hashed.bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
    replace::unchanged_file(&fd, f)?;
    hashed.files.fetch_add(1, Ordering::Relaxed);
    let digest = *hasher.finalize().as_bytes();
    if matches!(part, Part::All)
        && let Some(index) = index
    {
        index.insert(key, digest);
    }
    Ok(digest)
}

/// Splits `families` (of same-size files) into groups whose representatives hash equally.
fn split_by_hash(
    scan: &Scan,
    families: Vec<Family>,
    part: Part,
    hashed: &Hashed,
    index: Option<&FingerprintIndex>,
    plan_hints: Option<&[Option<[u8; 32]>]>,
) -> Vec<Vec<Family>> {
    let digests: Vec<Option<[u8; 32]>> = families
        .par_iter()
        .map(|fam| {
            match hash(
                scan,
                &scan.files[fam[0]],
                part,
                hashed,
                index,
                plan_hints
                    .and_then(|hints| hints.get(fam[0]))
                    .copied()
                    .flatten(),
            ) {
                Ok(digest) => Some(digest),
                Err(_) => {
                    hashed.errors.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        })
        .collect();
    let mut by_digest: HashMap<[u8; 32], Vec<Family>> = HashMap::new();
    for (fam, d) in families.into_iter().zip(digests) {
        if let Some(d) = d {
            by_digest.entry(d).or_default().push(fam);
        }
    }
    by_digest.into_values().filter(|g| g.len() > 1).collect()
}

/// Groups the files of at least `min_size` bytes into families with identical content.
///
/// Pure clones (same clone id, sharing all blocks) are one family without hashing. Families are
/// compared by hashing one representative each, first its first and last 4 KiB and then the
/// whole file.
pub fn content_groups(scan: &Scan, min_size: u64, hashed: &Hashed) -> Vec<ContentGroup> {
    content_groups_indexed(scan, min_size, hashed, None)
}

/// Plan with an optional cache of full hashes. Replacement still compares contents.
pub fn content_groups_indexed(
    scan: &Scan,
    min_size: u64,
    hashed: &Hashed,
    index: Option<&FingerprintIndex>,
) -> Vec<ContentGroup> {
    content_groups_with_plan(scan, min_size, hashed, index, None)
}

/// Use validated stored full hashes when available, retaining the normal
/// discovery path for missing entries.
pub fn content_groups_with_plan(
    scan: &Scan,
    min_size: u64,
    hashed: &Hashed,
    index: Option<&FingerprintIndex>,
    plan_hints: Option<&[Option<[u8; 32]>]>,
) -> Vec<ContentGroup> {
    let mut by_size: HashMap<(u32, u64), HashMap<(bool, u64), Family>> = HashMap::new();
    for (i, f) in scan.files.iter().enumerate() {
        if f.size < min_size {
            continue;
        }
        // A file that is not a pure clone may still have the inode number that is the clone id
        // of others, so the two kinds of keys must not mix.
        let key = if f.is_pure_clone() {
            (true, f.clone_id)
        } else {
            (false, f.ino)
        };
        by_size
            .entry((f.dev, f.size))
            .or_default()
            .entry(key)
            .or_default()
            .push(i);
    }
    let candidates: Vec<(u64, Vec<Family>)> = by_size
        .into_iter()
        .filter(|(_, fams)| fams.len() > 1)
        .map(|((_, size), fams)| (size, fams.into_values().collect()))
        .collect();
    candidates
        .into_par_iter()
        .flat_map_iter(|(size, families)| {
            // Full hashes can group cached and fresh representatives together.
            // Sampling would require reading cached files again.
            if plan_hints.is_some_and(|hints| {
                families
                    .iter()
                    .any(|family| hints.get(family[0]).is_some_and(Option::is_some))
            }) {
                return split_by_hash(scan, families, Part::All, hashed, index, plan_hints);
            }
            let by_ends = split_by_hash(scan, families, Part::Ends, hashed, index, None);
            if size <= 2 * END {
                return by_ends;
            }
            by_ends
                .into_iter()
                .flat_map(|fams| split_by_hash(scan, fams, Part::All, hashed, index, None))
                .collect()
        })
        .collect()
}

/// How replacing a file with a clone went.
pub struct Cloned {
    /// Result of installing the prepared replacement.
    pub replaced: Replaced,
    /// The identity of the clone, if nothing changed it since it took the target's place.
    pub clone: Option<Identity>,
    /// The replaced file, if it was asked to stay open.
    pub old: Option<OwnedFd>,
}

/// Compare the actual clone snapshot with the open target before replacing either name.
/// Replaces `target` in `dir` by a clone of the open file `source`, keeping the target's
/// metadata. Keeps the replaced file open if `keep_open`.
pub fn replace_with_clone(
    source: &OwnedFd,
    source_id: Identity,
    dir: &DirFd,
    target: &File,
    keep_open: bool,
) -> io::Result<Cloned> {
    let tfd = dir.open_file(&target.name)?;
    replace::unchanged_file(&tfd, target)?;
    let meta = Meta::read(&tfd, target)?;
    let (tmp, nfd) = Tmp::clone_of(dir, source)?;
    // The clone is an atomic snapshot of the source. If the source is still unchanged now, the
    // clone has the content that was compared.
    replace::unchanged_fd(source, source_id)?;
    if !replace::same_contents(&nfd, &tfd, target.size)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "clone and target contents differ",
        ));
    }
    let compressed = sys::fstat(nfd.as_raw_fd())?.st_flags & libc::UF_COMPRESSED != 0;
    meta.apply(&nfd, compressed)?;
    let before = Identity::of(&nfd)?;
    let (replaced, old) = tmp.replace_for(
        &target.name,
        tfd,
        target.into(),
        keep_open,
        veliqo_domain::certificate::CertificateAction::Share,
        veliqo_domain::certificate::Durability::Synchronized,
    )?;
    // The swap changes the clone's ctime, but not what a write would change.
    let identity = match Identity::of(&nfd) {
        Ok(identity) => Some(identity),
        Err(error) => {
            eprintln!("warning: cannot verify replaced clone: {error}");
            None
        }
    };
    let clone = identity.filter(|now| {
        now.generation != 0
            && Identity {
                ctime: before.ctime,
                ..*now
            } == before
    });
    Ok(Cloned {
        replaced,
        clone,
        old,
    })
}

#[cfg(test)]
#[path = "dedupe_tests.rs"]
mod tests;
