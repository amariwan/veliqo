//! Bounded, read-only discovery of native range sharing candidates.
//!
//! CDC fingerprints are hints. The filesystem must compare every range before
//! sharing it. Earlier files may supply later versions, forming a deterministic,
//! acyclic execution order.
//!
//! Discovery is bounded in four dimensions: chunks per file, chunks in the
//! global index, ranges per target and approximate index memory. Digesting is
//! parallel with worker-local buffers, but planning stays sequential so the
//! result does not depend on the worker count.
use crate::chunking::{Chunk, Chunker, Params};
use crate::portable::{CACHE_MIN_BYTES, FileEntry, Plan, Scan};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read};
use std::time::SystemTime;
use veliqo_domain::filesystem::{
    DedupeRange, FileStamp, FilesystemBackend, StorageExtent, Support,
};
use veliqo_domain::fingerprint::{ChunkCache, ChunkFingerprint, FileFingerprint};
use veliqo_policy::decision::{self, CandidateFacts, LatencyClass};
use veliqo_policy::workload::{AccessEvidence, WorkloadClass};

const READ_BYTES: usize = 64 * 1024;
/// Approximate retained bytes per global index entry (key, anchor and table
/// overhead), used to enforce the memory bound.
const INDEX_ENTRY_BYTES: usize = 192;
const ANCHORS_PER_CHUNK: usize = 3;

/// Hard bounds for one discovery pass.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum number of chunks held in the candidate index.
    pub max_index_chunks: usize,
    /// Maximum number of chunks examined per file.
    pub max_file_chunks: usize,
    /// Maximum number of proposed ranges for one target.
    pub max_ranges_per_target: usize,
    /// Max index, in bytes.
    pub max_index_bytes: usize,
    /// Bounds resident chunk lists and worker buffers across a batch.
    pub max_working_bytes: usize,
    /// Bounds retained execution ranges across the entire pass.
    pub max_plan_ranges: usize,
    /// A target needs at least this many aligned bytes to be planned.
    pub min_target_bytes: u64,
    /// Files digested between cache batches.
    pub batch_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_index_chunks: 250_000,
            max_file_chunks: 32_768,
            max_ranges_per_target: 8192,
            max_index_bytes: 32 * 1024 * 1024,
            max_working_bytes: 32 * 1024 * 1024,
            max_plan_ranges: 100_000,
            min_target_bytes: 8 * 1024,
            batch_files: 64,
        }
    }
}

/// Advisory resource headroom for the decision model.
#[derive(Debug, Clone, Copy)]
pub struct Resources {
    /// Cpu headroom, in percent.
    pub cpu_headroom_percent: u8,
    /// Io headroom, in percent.
    pub io_headroom_percent: u8,
}

impl Resources {
    /// Derives advisory CPU headroom from a system sample. No portable I/O
    /// pressure metric is available, so I/O remains unconstrained here.
    pub fn from_snapshot(snapshot: &veliqo_domain::ResourceSnapshot) -> Self {
        let cpu_headroom_percent = if snapshot.pressure_reason().is_some() {
            0
        } else if let (Some(load), Some(cpus)) = (snapshot.load_average, snapshot.parallelism)
            && load.is_finite()
            && load >= 0.0
            && cpus > 0
        {
            (100.0 - load * 100.0 / cpus as f64).clamp(0.0, 100.0) as u8
        } else {
            100
        };
        Self {
            cpu_headroom_percent,
            io_headroom_percent: 100,
        }
    }
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            cpu_headroom_percent: 100,
            io_headroom_percent: 100,
        }
    }
}

/// Optional inputs for a discovery pass.
#[derive(Default)]
pub struct Options<'a> {
    /// Durable chunk cache. Entries are validated before use and are never
    /// authoritative for mutation.
    pub cache: Option<&'a dyn ChunkCache>,
    /// Bounds on the amount of partial planning work.
    pub limits: Limits,
    /// Hashing threads. The plan is identical for every value.
    pub workers: usize,
    /// Clock for workload classification. Without it files stay `Unknown`.
    pub now: Option<SystemTime>,
    /// Resource constraints applied during partial planning.
    pub resources: Resources,
}

#[derive(Debug, Clone)]
/// A target range selected for partial sharing.
pub struct PartialTarget {
    /// Index of the source file in the scanned file list.
    pub source: usize,
    /// Index of the target file in the scanned file list.
    pub target: usize,
    /// Candidate byte ranges to share with the source.
    pub ranges: Vec<DedupeRange>,
    /// Deterministic decision score; higher is more valuable.
    pub score: i64,
}

#[derive(Debug, Default)]
/// Candidate range sharing work, subject to native validation.
pub struct PartialPlan {
    /// Files and byte ranges proposed for sharing.
    pub targets: Vec<PartialTarget>,
    /// Number of files whose content could not be read.
    pub read_errors: u64,
    /// Number of files ineligible for this backend.
    pub unsupported_files: u64,
    /// Some files or ranges were omitted because a discovery bound was reached.
    pub capped: bool,
    /// Bytes covered by planned ranges.
    pub planned_bytes: u64,
    /// Candidates dropped by the cost model or the minimum threshold.
    pub skipped_unprofitable: u64,
    /// Number of chunk results reused from the cache.
    pub cache_hits: u64,
    /// Number of chunk results absent from the cache.
    pub cache_misses: u64,
    /// Small files hashed directly without consulting the durable cache.
    pub cache_bypasses: u64,
    /// Number of cache operations that failed.
    pub cache_errors: u64,
    /// Number of files with unknown extent layout.
    pub layout_unknown: u64,
    /// Total number of proposed ranges.
    pub range_count: usize,
}

type ChunkKey = (u64, u64, u32, [u8; 32]);

/// Fast non-cryptographic hashing for the in-memory chunk index.
///
/// Keys already contain BLAKE3 digests, so this hash only has to spread
/// buckets; the default SipHash would add cost without adding resistance.
#[derive(Default)]
struct ChunkHasher(u64);

impl ChunkHasher {
    fn add(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl std::hash::Hasher for ChunkHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for word in bytes.chunks(8) {
            let mut buffer = [0u8; 8];
            buffer[..word.len()].copy_from_slice(word);
            self.add(u64::from_le_bytes(buffer));
        }
    }

    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }
}

type ChunkMap = HashMap<ChunkKey, Anchors, std::hash::BuildHasherDefault<ChunkHasher>>;

#[derive(Debug, Clone, Copy)]
struct Anchor {
    file: usize,
    offset: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Anchors([Option<Anchor>; ANCHORS_PER_CHUNK]);

impl Anchors {
    fn add(&mut self, anchor: Anchor) {
        if self
            .0
            .iter()
            .flatten()
            .any(|entry| entry.file == anchor.file)
        {
            return;
        }
        if self.0[0].is_none() {
            self.0[0] = Some(anchor);
        } else {
            // Keep the first source and the two most recent versions.
            self.0[1] = self.0[2];
            self.0[2] = Some(anchor);
        }
    }
}

/// A file that passed the cheap filters and is ready for digesting.
#[derive(Debug, Clone, Copy)]
struct Prepared {
    target: usize,
    volume: u64,
    alignment: u64,
    source_only: bool,
}

enum DigestResult {
    Chunks(Vec<ChunkFingerprint>),
    TooLarge,
    Failed,
    Cancelled,
}

/// Worker-local reusable buffers.
struct DigestBuffers {
    read: Vec<u8>,
    pending: Vec<u8>,
}

impl DigestBuffers {
    fn new() -> Self {
        Self {
            read: vec![0; READ_BYTES],
            pending: Vec::with_capacity(READ_BYTES + Params::default().max_size as usize),
        }
    }
}

fn verify_entry_identity(entry: &FileEntry, backend: &impl FilesystemBackend) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(&entry.path)?;
    if backend.is_link(&metadata)
        || !metadata.is_file()
        || backend.stamp_path_with_metadata(&entry.path, &metadata)? != entry.stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed before chunking",
        ));
    }
    Ok(())
}

fn stream_file(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    buffers: &mut DigestBuffers,
    mut accept: impl FnMut(ChunkFingerprint) -> io::Result<()>,
) -> io::Result<()> {
    buffers.pending.clear();
    verify_entry_identity(entry, backend)?;
    let (mut file, stamp) = backend.open_read_stamped(&entry.path)?;
    if stamp != entry.stamp {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed while opening",
        ));
    }
    let params = Params::default();
    let mut chunker = Chunker::new(params);
    let mut base = 0u64;
    loop {
        if cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let count = file.read(&mut buffers.read)?;
        buffers.pending.extend_from_slice(&buffers.read[..count]);
        let mut end = base;
        let mut failure = None;
        let mut emit = |chunk: Chunk| {
            let start = (chunk.offset - base) as usize;
            let stop = start + chunk.length as usize;
            if failure.is_none() {
                failure = accept(ChunkFingerprint {
                    offset: chunk.offset,
                    length: chunk.length,
                    hash: *blake3::hash(&buffers.pending[start..stop]).as_bytes(),
                })
                .err();
            }
            end = chunk.end();
        };
        if count == 0 {
            chunker.finish(&mut emit);
        } else {
            chunker.push(&buffers.read[..count], &mut emit);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        buffers.pending.drain(..(end - base) as usize);
        base = end;
        if count == 0 {
            break;
        }
    }
    if backend.stamp_file(&file)? != entry.stamp || backend.stamp_path(&entry.path)? != entry.stamp
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed while chunking",
        ));
    }
    Ok(())
}

fn digest_file(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    cancelled: &impl Fn() -> bool,
    buffers: &mut DigestBuffers,
    limits: &Limits,
) -> io::Result<Vec<ChunkFingerprint>> {
    // Large files use the paged streaming cache instead of building a list.
    if entry.stamp.length
        > (limits.max_file_chunks as u64).saturating_mul(u64::from(Params::default().avg_size))
    {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "streaming file",
        ));
    }
    let mut chunks = Vec::new();
    stream_file(entry, backend, cancelled, buffers, |chunk| {
        if chunks.len() >= limits.max_file_chunks {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "chunk limit reached",
            ));
        }
        chunks.push(chunk);
        Ok(())
    })?;
    Ok(chunks)
}

/// Structural validation of an untrusted cached chunk list.
///
/// The list must cover the file exactly, with bounded chunk sizes, or it is
/// discarded and the file is read again.
fn valid_cached(chunks: &[ChunkFingerprint], length: u64, limits: &Limits) -> bool {
    if chunks.len() > chunk_bound(length, limits.max_file_chunks) {
        return false;
    }
    let params = Params::default();
    let mut offset = 0u64;
    for chunk in chunks {
        if chunk.offset != offset
            || chunk.length == 0
            || chunk.length > params.max_size
            || chunk.hash == [0; 32]
        {
            return false;
        }
        let Some(end) = offset.checked_add(u64::from(chunk.length)) else {
            return false;
        };
        offset = end;
    }
    offset == length
}

// All chunks except the last contain at least min_size bytes. Use this bound
// for both cache decoding and batch budgeting, even for an untrusted cache.
fn chunk_bound(length: u64, limit: usize) -> usize {
    let count = length.div_ceil(u64::from(Params::default().min_size));
    usize::try_from(count).unwrap_or(usize::MAX).min(limit)
}

fn cache_key(stamp: &FileStamp) -> Option<FileFingerprint> {
    (stamp.length >= CACHE_MIN_BYTES)
        .then(|| FileFingerprint::from_stamp(stamp))
        .flatten()
}

fn validate_cached_chunks(
    entry: &FileEntry,
    backend: &impl FilesystemBackend,
    chunks: Vec<ChunkFingerprint>,
    limits: &Limits,
) -> Option<Vec<ChunkFingerprint>> {
    let bound = chunk_bound(entry.stamp.length, limits.max_file_chunks);
    // A hit still needs the cheap identity check: the index may be from an
    // earlier run and the file may have changed since the scan.
    if chunks.len() > bound
        || verify_entry_identity(entry, backend).is_err()
        || !valid_cached(&chunks, entry.stamp.length, limits)
    {
        return None;
    }
    Some(chunks)
}

fn digest_parallel(
    prepared: &[Prepared],
    scan: &Scan,
    backend: &impl FilesystemBackend,
    limits: &Limits,
    workers: usize,
    cancelled: &(impl Fn() -> bool + Sync),
) -> Vec<(usize, DigestResult)> {
    if prepared.is_empty() {
        return Vec::new();
    }
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let workers = workers.clamp(1, prepared.len().max(1));
    if workers == 1 {
        let mut buffers = DigestBuffers::new();
        return prepared
            .iter()
            .map(|item| {
                let result = digest_file(
                    &scan.files[item.target],
                    backend,
                    cancelled,
                    &mut buffers,
                    limits,
                );
                (item.target, classify_digest(result))
            })
            .collect();
    }
    let next = AtomicUsize::new(0);
    let collected: Mutex<Vec<(usize, DigestResult)>> =
        Mutex::new(Vec::with_capacity(prepared.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut buffers = DigestBuffers::new();
                let mut local = Vec::new();
                loop {
                    let position = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = prepared.get(position) else {
                        break;
                    };
                    if cancelled() {
                        break;
                    }
                    let result = digest_file(
                        &scan.files[item.target],
                        backend,
                        cancelled,
                        &mut buffers,
                        limits,
                    );
                    local.push((item.target, classify_digest(result)));
                }
                if !local.is_empty() {
                    collected
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .extend(local);
                }
            });
        }
    });
    let mut results = collected
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    results.sort_by_key(|(target, _)| *target);
    results
}

fn classify_digest(result: io::Result<Vec<ChunkFingerprint>>) -> DigestResult {
    match result {
        Ok(chunks) => DigestResult::Chunks(chunks),
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => DigestResult::TooLarge,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => DigestResult::Cancelled,
        Err(_) => DigestResult::Failed,
    }
}

/// Retain the aligned interior of a contiguous matching run.
fn align(range: DedupeRange, alignment: u64) -> Option<DedupeRange> {
    if alignment == 0 || range.source_offset % alignment != range.target_offset % alignment {
        return None;
    }
    let skip = (alignment - range.source_offset % alignment) % alignment;
    let length = range.length.checked_sub(skip)? / alignment * alignment;
    (length > 0).then_some(DedupeRange {
        source_offset: range.source_offset + skip,
        target_offset: range.target_offset + skip,
        length,
    })
}

/// Collects ranges for one source, coalescing adjacent matches.
#[derive(Default)]
struct RangeSet {
    ranges: Vec<DedupeRange>,
    capped: bool,
}

impl RangeSet {
    fn push(&mut self, range: DedupeRange, max: usize) {
        if let Some(last) = self.ranges.last_mut()
            && last.target_offset + last.length == range.target_offset
            && last.source_offset + last.length == range.source_offset
        {
            last.length += range.length;
            return;
        }
        if self.ranges.len() < max {
            self.ranges.push(range);
        } else {
            self.capped = true;
        }
    }
}

/// Sorts by target offset, merges adjacent ranges and drops overlaps.
fn normalize(ranges: Vec<DedupeRange>, alignment: u64, max: usize) -> Vec<DedupeRange> {
    let mut aligned: Vec<DedupeRange> = ranges
        .into_iter()
        .filter_map(|range| align(range, alignment))
        .collect();
    aligned.sort_by_key(|range| (range.target_offset, range.source_offset));
    let mut normalized: Vec<DedupeRange> = Vec::with_capacity(aligned.len().min(max));
    for range in aligned {
        if let Some(last) = normalized.last_mut() {
            let target_end = last.target_offset.saturating_add(last.length);
            let source_end = last.source_offset.saturating_add(last.length);
            if range.target_offset < target_end {
                // Overlapping target ranges cannot be shared twice.
                continue;
            }
            if range.target_offset == target_end && range.source_offset == source_end {
                last.length = last.length.saturating_add(range.length);
                continue;
            }
        }
        if normalized.len() < max {
            normalized.push(range);
        }
    }
    normalized
}

/// A rough fragmentation signal: small average ranges score worse.
fn fragmentation_percent(bytes: u64, ranges: usize) -> u8 {
    if ranges == 0 {
        return 100;
    }
    let average = bytes / ranges as u64;
    let max = u64::from(Params::default().max_size);
    (100u64.saturating_sub(average.saturating_mul(100) / max)).min(100) as u8
}

fn workload_of(entry: &FileEntry, now: Option<SystemTime>) -> WorkloadClass {
    match now {
        Some(now) => {
            let evidence = AccessEvidence::from_stamp(&entry.stamp, now);
            veliqo_policy::classify(&evidence).class
        }
        None => WorkloadClass::Unknown,
    }
}

fn assess_source(
    target: &FileEntry,
    ranges: &[DedupeRange],
    workload: WorkloadClass,
    resources: Resources,
) -> decision::Assessment {
    let bytes: u64 = ranges.iter().map(|range| range.length).sum();
    // Charge half a read per target byte for chunking and hashing. This is a
    // conservative estimate; cached chunks and multiple sources can share that
    // work. Sparse matches should not justify scanning a large target.
    let scan_percent = (u128::from(target.stamp.length) * 50 / u128::from(bytes.max(1)))
        .min(u128::from(u32::MAX)) as u32;
    let write_cost = match workload {
        WorkloadClass::Hot => 100,
        WorkloadClass::Warm => 50,
        WorkloadClass::Unknown => 25,
        WorkloadClass::Cold => 5,
    };
    decision::assess(&CandidateFacts {
        reclaimable_bytes: bytes,
        range_count: ranges.len().min(u32::MAX as usize) as u32,
        target_bytes: target.stamp.length,
        workload,
        // The planner only runs where the backend declared an alignment.
        backend: Support::Conditional,
        already_shared_bytes: 0,
        compressed_percent: None,
        latency: LatencyClass::from_workload(workload),
        read_amplification_percent: 100u32.saturating_add(scan_percent),
        write_amplification_percent: write_cost,
        fragmentation_percent: fragmentation_percent(bytes, ranges.len()),
        cpu_headroom_percent: resources.cpu_headroom_percent,
        io_headroom_percent: resources.io_headroom_percent,
    })
}

/// Records chunks as sources unless a bound is reached.
fn index_chunks(
    index: &mut ChunkMap,
    chunks: &[ChunkFingerprint],
    file: usize,
    volume: u64,
    alignment: u64,
    limits: &Limits,
    capped: &mut bool,
) {
    use std::collections::hash_map::Entry;

    let max_entries = limits
        .max_index_chunks
        .min(limits.max_index_bytes / INDEX_ENTRY_BYTES);
    let mut entries = index.len();
    for chunk in chunks {
        let key = (volume, alignment, chunk.length, chunk.hash);
        let anchor = Anchor {
            file,
            offset: chunk.offset,
        };
        match index.entry(key) {
            Entry::Occupied(mut entry) => entry.get_mut().add(anchor),
            Entry::Vacant(entry) if entries < max_entries => {
                let mut anchors = Anchors::default();
                anchors.add(anchor);
                entry.insert(anchors);
                entries += 1;
            }
            Entry::Vacant(_) => *capped = true,
        }
    }
}

/// Collect a bounded number of candidate runs for the current target.
#[derive(Default)]
struct Matches {
    // Keys are bounded scan indices, never values supplied by the cache.
    sources: HashMap<usize, RangeSet, std::hash::BuildHasherDefault<ChunkHasher>>,
    count: usize,
    capped: bool,
}

/// Keep contiguous blocks spread across a large file as bounded source anchors.
/// Reservoir selection is deterministic and independent of worker scheduling.
struct ChunkSample {
    blocks: Vec<Vec<ChunkFingerprint>>,
    current: Vec<ChunkFingerprint>,
    block_size: usize,
    capacity: usize,
    seen: u64,
}

impl ChunkSample {
    fn new(limit: usize) -> Self {
        let block_size = limit.clamp(1, 32);
        Self {
            blocks: Vec::new(),
            current: Vec::with_capacity(block_size),
            block_size,
            capacity: (limit / block_size).max(1),
            seen: 0,
        }
    }

    fn push(&mut self, chunk: ChunkFingerprint) {
        self.current.push(chunk);
        if self.current.len() == self.block_size {
            self.finish_block();
        }
    }

    fn finish_block(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let block = std::mem::replace(&mut self.current, Vec::with_capacity(self.block_size));
        self.seen += 1;
        if self.blocks.len() < self.capacity {
            self.blocks.push(block);
        } else {
            // SplitMix64 produces a stable reservoir choice for each block.
            let mut value = self.seen.wrapping_add(0x9e37_79b9_7f4a_7c15);
            value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            value ^= value >> 31;
            let slot = (value % self.seen) as usize;
            if slot < self.capacity {
                self.blocks[slot] = block;
            }
        }
    }

    fn finish(mut self) -> Vec<ChunkFingerprint> {
        self.finish_block();
        let mut chunks: Vec<_> = self.blocks.into_iter().flatten().collect();
        chunks.sort_unstable_by_key(|chunk| chunk.offset);
        chunks
    }
}

struct StreamCollector {
    matches: Matches,
    sample: ChunkSample,
    offset: u64,
}

impl StreamCollector {
    fn new(limit: usize) -> Self {
        Self {
            matches: Matches::default(),
            sample: ChunkSample::new(limit),
            offset: 0,
        }
    }

    fn accept(
        &mut self,
        chunk: ChunkFingerprint,
        item: Prepared,
        scan: &Scan,
        index: &ChunkMap,
        limits: &Limits,
    ) -> io::Result<()> {
        if chunk.offset != self.offset
            || chunk.length == 0
            || chunk.length > Params::default().max_size
            || chunk.hash == [0; 32]
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid streamed fingerprint",
            ));
        }
        self.offset = self
            .offset
            .checked_add(u64::from(chunk.length))
            .filter(|offset| *offset <= scan.files[item.target].stamp.length)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk offset"))?;
        self.matches
            .add(chunk, item, scan, index, limits.max_ranges_per_target);
        self.sample.push(chunk);
        Ok(())
    }
}

impl Matches {
    fn add(
        &mut self,
        chunk: ChunkFingerprint,
        item: Prepared,
        scan: &Scan,
        index: &ChunkMap,
        max: usize,
    ) {
        if item.source_only {
            return;
        }
        let Some(anchors) = index.get(&(item.volume, item.alignment, chunk.length, chunk.hash))
        else {
            return;
        };
        for anchor in anchors.0.iter().flatten() {
            if scan.files[anchor.file].stamp.id == scan.files[item.target].stamp.id {
                continue;
            }
            if self.count >= max {
                self.capped = true;
                continue;
            }
            let ranges = self.sources.entry(anchor.file).or_default();
            let previous = ranges.ranges.len();
            ranges.push(
                DedupeRange {
                    source_offset: anchor.offset,
                    target_offset: chunk.offset,
                    length: u64::from(chunk.length),
                },
                max,
            );
            self.count += ranges.ranges.len() - previous;
        }
    }
}

/// Compare versioned names within the same directory and extension.
fn version_affinity(a: &std::path::Path, b: &std::path::Path) -> (bool, u64) {
    fn stem(path: &std::path::Path) -> Option<(&str, Option<u64>)> {
        let name = path.file_stem()?.to_str()?;
        if let Some((base, suffix)) = name.rsplit_once("-v").or_else(|| name.rsplit_once("_v"))
            && !base.is_empty()
            && let Ok(version) = suffix.parse::<u64>()
        {
            return Some((base, Some(version)));
        }
        if let Some(prefix) = name.strip_suffix(')')
            && let Some((base, suffix)) = prefix.rsplit_once(" (")
            && !base.is_empty()
            && let Ok(version) = suffix.parse::<u64>()
        {
            return Some((base, Some(version)));
        }
        Some((name, None))
    }
    if a.parent() != b.parent() || a.extension() != b.extension() {
        return (false, u64::MAX);
    }
    match (stem(a), stem(b)) {
        (Some((a, av)), Some((b, bv))) if a == b && (av.is_some() || bv.is_some()) => {
            (true, av.unwrap_or(0).abs_diff(bv.unwrap_or(0)))
        }
        _ => (false, u64::MAX),
    }
}

/// Intersect aligned candidates with allocated, unshared target extents.
/// Never credit holes, unwritten data, or extents already shared.
fn unshared_ranges(
    ranges: &[DedupeRange],
    extents: &[StorageExtent],
    alignment: u64,
    max: usize,
) -> Vec<DedupeRange> {
    let mut result = Vec::new();
    for range in ranges {
        let end = range.target_offset.saturating_add(range.length);
        let first = extents.partition_point(|extent| {
            extent.offset.saturating_add(extent.length) <= range.target_offset
        });
        for extent in &extents[first..] {
            if extent.offset >= end {
                break;
            }
            if extent.shared {
                continue;
            }
            let start = range.target_offset.max(extent.offset);
            let stop = end.min(extent.offset.saturating_add(extent.length));
            if stop <= start {
                continue;
            }
            let piece = DedupeRange {
                source_offset: range
                    .source_offset
                    .saturating_add(start - range.target_offset),
                target_offset: start,
                length: stop - start,
            };
            if let Some(piece) = align(piece, alignment) {
                if let Some(last) = result.last_mut() {
                    let last: &mut DedupeRange = last;
                    if last.target_offset + last.length == piece.target_offset
                        && last.source_offset + last.length == piece.source_offset
                    {
                        last.length += piece.length;
                        continue;
                    }
                }
                if result.len() >= max {
                    return result;
                }
                result.push(piece);
            }
        }
    }
    result
}

/// Subtract intervals already assigned to a better source.
fn without_overlap(ranges: &[DedupeRange], occupied: &BTreeMap<u64, u64>) -> Vec<DedupeRange> {
    let mut result = Vec::new();
    for range in ranges {
        let start = range.target_offset;
        let end = start.saturating_add(range.length);
        let mut cursor = occupied
            .range(..=start)
            .next_back()
            .map_or(start, |(_, end)| start.max(*end))
            .min(end);
        for (&other_start, &other_end) in occupied.range(start..end) {
            if cursor < other_start {
                result.push(DedupeRange {
                    source_offset: range.source_offset + (cursor - start),
                    target_offset: cursor,
                    length: other_start - cursor,
                });
            }
            cursor = cursor.max(other_end).min(end);
        }
        if cursor < end {
            result.push(DedupeRange {
                source_offset: range.source_offset + (cursor - start),
                target_offset: cursor,
                length: end - cursor,
            });
        }
    }
    result
}

/// Discover candidates on supported filesystems. Whole-file targets are
/// omitted because their identities can change during whole-file execution.
/// The first member of each group remains available as a read-only source.
pub fn plan_with_options(
    scan: &Scan,
    whole: &Plan,
    backend: &impl FilesystemBackend,
    options: &Options<'_>,
    cancelled: &(impl Fn() -> bool + Sync),
) -> PartialPlan {
    let whole_files: HashSet<_> = whole.groups.iter().flatten().copied().collect();
    let whole_sources: HashSet<_> = whole
        .groups
        .iter()
        .filter_map(|group| group.first().copied())
        .collect();
    let mut index = ChunkMap::default();
    let mut result = PartialPlan::default();
    let mut limits = options.limits;
    // The native executor also bounds the number of ranges in a request.
    limits.max_ranges_per_target = limits
        .max_ranges_per_target
        .min(8192)
        .min(limits.max_working_bytes / 1024);
    // Reserve room for candidate maps and normalized range lists while the
    // batch's chunk lists are still resident.
    let chunk_budget = limits
        .max_working_bytes
        .saturating_sub(limits.max_ranges_per_target.saturating_mul(512));
    // Include chunk lists, candidate ranges, cache payloads and worker buffers.
    // Reduce the per-file limit if even a single file would exceed the budget.
    let buffer_cost = READ_BYTES * 3 + Params::default().max_size as usize;
    let per_chunk_cost = 256usize;
    limits.max_file_chunks = limits
        .max_file_chunks
        .min(chunk_budget.saturating_sub(buffer_cost) / per_chunk_cost);
    if limits.max_file_chunks == 0 {
        result.capped = true;
        return result;
    }
    let batch_limit = limits.batch_files.max(1);
    let mut cursor = 0usize;
    'outer: while cursor < scan.files.len() {
        if cancelled() {
            break;
        }
        let mut batch: Vec<Prepared> = Vec::new();
        let mut batch_cost = 0usize;
        while batch.len() < batch_limit && cursor < scan.files.len() {
            let target = cursor;
            cursor += 1;
            if (whole_files.contains(&target) && !whole_sources.contains(&target))
                || scan.files[target].stamp.length < limits.min_target_bytes
            {
                continue;
            }
            let file = &scan.files[target];
            let Some(id) = file.stamp.id else { continue };
            // Budget by the maximum possible chunks in this file, not by the
            // maximum allowed for every file. The latter creates tiny batches
            // and repeated SQLite transactions for small files.
            let file_cost = buffer_cost.saturating_add(
                chunk_bound(file.stamp.length, limits.max_file_chunks)
                    .saturating_mul(per_chunk_cost),
            );
            if !batch.is_empty() && file_cost > chunk_budget.saturating_sub(batch_cost) {
                cursor -= 1;
                break;
            }
            let alignment = match backend.dedupe_range_alignment(&file.path) {
                Ok(Some(alignment))
                    if alignment.is_power_of_two() && alignment <= 16 * 1024 * 1024 =>
                {
                    alignment
                }
                Ok(_) => {
                    result.unsupported_files += 1;
                    continue;
                }
                Err(_) => {
                    result.read_errors += 1;
                    continue;
                }
            };
            batch.push(Prepared {
                target,
                volume: id.volume,
                alignment,
                source_only: whole_sources.contains(&target),
            });
            batch_cost = batch_cost.saturating_add(file_cost);
        }
        if batch.is_empty() {
            continue;
        }
        let mut hits = HashMap::new();
        let mut misses = Vec::new();
        let mut seen_keys = Vec::new();
        let requests: Vec<_> = if options.cache.is_some() {
            batch
                .iter()
                .filter_map(|item| {
                    let stamp = &scan.files[item.target].stamp;
                    cache_key(stamp)
                        .map(|key| (key, chunk_bound(stamp.length, limits.max_file_chunks)))
                })
                .collect()
        } else {
            Vec::new()
        };
        // A failed batch falls back to individual lookups, so one bad row
        // cannot prevent reuse of the remaining entries.
        let mut loaded = options
            .cache
            .filter(|_| !requests.is_empty())
            .and_then(|cache| {
                cache
                    .load_chunks_many_bounded(&requests)
                    .ok()
                    .filter(|rows| rows.len() == requests.len())
                    .map(Vec::into_iter)
            });
        for item in &batch {
            let entry = &scan.files[item.target];
            let bypass = options.cache.is_some() && entry.stamp.length < CACHE_MIN_BYTES;
            let cached = match (options.cache, cache_key(&entry.stamp)) {
                (Some(cache), Some(key)) => {
                    let chunks = match loaded.as_mut() {
                        Some(rows) => Ok(rows.next().flatten()),
                        None => cache.load_chunks_bounded(
                            &key,
                            chunk_bound(entry.stamp.length, limits.max_file_chunks),
                        ),
                    };
                    chunks
                        .map(|chunks| {
                            chunks.and_then(|c| validate_cached_chunks(entry, backend, c, &limits))
                        })
                        .map_err(|_| ())
                }
                _ => Ok(None),
            };
            match cached {
                Ok(Some(chunks)) => {
                    result.cache_hits += 1;
                    if let Some(key) = cache_key(&entry.stamp) {
                        seen_keys.push(key);
                    }
                    hits.insert(item.target, chunks);
                }
                Ok(None) => {
                    if bypass {
                        result.cache_bypasses += 1;
                    } else {
                        result.cache_misses += 1;
                    }
                    misses.push(*item);
                }
                Err(()) => {
                    result.cache_errors += 1;
                    misses.push(*item);
                }
            }
        }
        let digests = digest_parallel(&misses, scan, backend, &limits, options.workers, cancelled);
        let mut resolved: HashMap<_, _> = digests.into_iter().collect();
        let mut store = Vec::new();
        for item in &batch {
            let mut matches = Matches::default();
            let mut complete = true;
            let (digest, from_cache) = match hits.remove(&item.target) {
                Some(chunks) => (DigestResult::Chunks(chunks), true),
                None => (
                    resolved
                        .remove(&item.target)
                        .unwrap_or(DigestResult::Failed),
                    false,
                ),
            };
            let chunks = match digest {
                DigestResult::Chunks(chunks) => chunks,
                DigestResult::TooLarge => {
                    complete = false;
                    // Visit complete cached pages or hash and persist them in
                    // one transaction. Only bounded source anchors stay in RAM.
                    let entry = &scan.files[item.target];
                    let key = cache_key(&entry.stamp);
                    let mut collector = StreamCollector::new(limits.max_file_chunks);
                    let mut loaded = false;
                    if let (Some(cache), Some(key)) = (options.cache, key) {
                        let hit = (|| {
                            verify_entry_identity(entry, backend)?;
                            let present = cache.visit_chunks(&key, &mut |page| {
                                if cancelled() {
                                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                                }
                                for chunk in page {
                                    collector.accept(*chunk, *item, scan, &index, &limits)?;
                                }
                                Ok(())
                            })?;
                            verify_entry_identity(entry, backend)?;
                            Ok::<_, io::Error>(present && collector.offset == entry.stamp.length)
                        })();
                        match hit {
                            Ok(true) => {
                                loaded = true;
                                result.cache_hits += 1;
                                result.cache_misses = result.cache_misses.saturating_sub(1);
                            }
                            Ok(false) => {}
                            Err(_) => result.cache_errors += 1,
                        }
                    }
                    let streamed = if loaded {
                        Ok(())
                    } else {
                        collector = StreamCollector::new(limits.max_file_chunks);
                        let stored = if let (Some(cache), Some(key)) = (options.cache, key) {
                            cache.store_chunks_stream(&key, &mut |sink| {
                                stream_file(
                                    entry,
                                    backend,
                                    cancelled,
                                    &mut DigestBuffers::new(),
                                    |chunk| {
                                        sink(chunk)?;
                                        collector.accept(chunk, *item, scan, &index, &limits)
                                    },
                                )
                            })
                        } else {
                            Ok(false)
                        };
                        match stored {
                            Ok(true) => Ok(()),
                            outcome => {
                                if outcome.is_err() {
                                    result.cache_errors += 1;
                                }
                                collector = StreamCollector::new(limits.max_file_chunks);
                                stream_file(
                                    entry,
                                    backend,
                                    cancelled,
                                    &mut DigestBuffers::new(),
                                    |chunk| collector.accept(chunk, *item, scan, &index, &limits),
                                )
                            }
                        }
                    };
                    match streamed {
                        Ok(()) => {
                            matches = collector.matches;
                            let sample = collector.sample.finish();
                            result.capped |= collector.offset
                                > sample.iter().map(|c| u64::from(c.length)).sum::<u64>();
                            sample
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => break 'outer,
                        Err(_) => {
                            result.read_errors += 1;
                            continue;
                        }
                    }
                }
                DigestResult::Cancelled => break 'outer,
                DigestResult::Failed => {
                    result.read_errors += 1;
                    continue;
                }
            };
            if cancelled() {
                break 'outer;
            }
            let target = &scan.files[item.target];
            if complete {
                for chunk in &chunks {
                    matches.add(*chunk, *item, scan, &index, limits.max_ranges_per_target);
                }
            }
            result.capped |= matches.capped;
            if !matches.sources.is_empty() {
                let layout = (|| {
                    // The descriptor is checked before observing extents and
                    // both descriptor and path are checked again afterwards.
                    let (file, stamp) = backend.open_read_stamped(&target.path)?;
                    if stamp != target.stamp {
                        return Ok(None);
                    }
                    let extents = backend.storage_extents(&file)?;
                    if backend.stamp_file(&file)? != target.stamp
                        || backend.stamp_path(&target.path)? != target.stamp
                    {
                        return Ok(None);
                    }
                    Ok::<_, io::Error>(extents)
                })();
                if let Ok(Some(extents)) = layout {
                    let workload = workload_of(target, options.now);
                    let mut candidates = Vec::new();
                    for (source, ranges) in matches.sources {
                        result.capped |= ranges.capped;
                        let ranges =
                            normalize(ranges.ranges, item.alignment, limits.max_ranges_per_target);
                        let ranges = unshared_ranges(
                            &ranges,
                            &extents,
                            item.alignment,
                            limits.max_ranges_per_target,
                        );
                        let assessment =
                            assess_source(target, &ranges, workload, options.resources);
                        if assessment.accepted {
                            let bytes: u64 = ranges.iter().map(|range| range.length).sum();
                            let (family, distance) =
                                version_affinity(&scan.files[source].path, &target.path);
                            let local = scan.files[source].path.parent() == target.path.parent();
                            candidates.push((
                                source,
                                ranges,
                                assessment.score,
                                bytes,
                                family,
                                distance,
                                local,
                            ));
                        } else {
                            result.skipped_unprofitable += 1;
                        }
                    }
                    candidates.sort_by_key(|(source, _, score, bytes, family, distance, local)| {
                        (
                            std::cmp::Reverse(*score),
                            std::cmp::Reverse(*family),
                            *distance,
                            std::cmp::Reverse(*local),
                            std::cmp::Reverse(*bytes),
                            *source,
                        )
                    });
                    let mut occupied = BTreeMap::new();
                    for (source, ranges, _, _, _, _, _) in candidates {
                        let ranges = without_overlap(&ranges, &occupied);
                        let assessment =
                            assess_source(target, &ranges, workload, options.resources);
                        if !assessment.accepted {
                            result.skipped_unprofitable += 1;
                            continue;
                        }
                        if result.range_count.saturating_add(ranges.len()) > limits.max_plan_ranges
                        {
                            result.capped = true;
                            continue;
                        }
                        let bytes: u64 = ranges.iter().map(|range| range.length).sum();
                        for range in &ranges {
                            occupied
                                .insert(range.target_offset, range.target_offset + range.length);
                        }
                        result.planned_bytes = result.planned_bytes.saturating_add(bytes);
                        result.range_count += ranges.len();
                        result.targets.push(PartialTarget {
                            source,
                            target: item.target,
                            ranges,
                            score: assessment.score,
                        });
                    }
                } else {
                    result.layout_unknown += 1;
                }
            }
            // Index every file, including targets: a later version may reuse
            // chunks introduced by this version. Sources always precede targets.
            index_chunks(
                &mut index,
                &chunks,
                item.target,
                item.volume,
                item.alignment,
                &limits,
                &mut result.capped,
            );
            if complete
                && !from_cache
                && let Some(key) = cache_key(&target.stamp)
            {
                store.push((key, chunks));
            }
        }
        if let Some(cache) = options.cache {
            if !store.is_empty() && cache.store_chunks_many(&store).is_err() {
                result.cache_errors += 1;
            }
            if !seen_keys.is_empty() && cache.mark_seen(&seen_keys).is_err() {
                result.cache_errors += 1;
            }
        }
    }
    result
}

/// Plans with default limits and no cache.
pub fn plan(
    scan: &Scan,
    whole: &Plan,
    backend: &impl FilesystemBackend,
    cancelled: &(impl Fn() -> bool + Sync),
) -> PartialPlan {
    plan_with_options(scan, whole, backend, &Options::default(), cancelled)
}

#[cfg(test)]
#[path = "partial_tests.rs"]
mod tests;
