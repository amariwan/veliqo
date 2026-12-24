//! APFS transparent compression (decmpfs): writes a compressed copy of a file and swaps it in.
//!
//! The data is split into 64 KiB blocks that are compressed independently. A file whose single
//! compressed block is small enough lives entirely in the `com.apple.decmpfs` xattr; otherwise
//! the blocks go into the resource fork, preceded by a table of `u32` block offsets.

use crate::replace::{self, DirFd, Identity, Meta, Replaced, Tmp, unsupported};
use crate::scan::File;
use crate::sys;
use rayon::prelude::*;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use veliqo_policy::access::{AccessMeasurement, AccessPrediction};
use veliqo_policy::efficiency::{self, Costs, Observation, Rates};

/// Uncompressed bytes per resource fork compression block.
pub const BLOCK: usize = 64 * 1024;
const MAX_INLINE: usize = 3802 - 16;
/// APFS keeps a decmpfs xattr in the inode only up to about this size. A larger one takes a block
/// of its own, as a resource fork would.
const EMBEDDED_XATTR: usize = 120;
const CHUNK_BLOCKS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
/// Compression algorithm supported by this backend.
pub enum Algorithm {
    /// Select using bounded content samples and native decode measurements.
    Auto,
    /// Fastest to compress and decompress, but weak on small inputs.
    Lzbitmap,
    /// About 10% smaller than LZBITMAP and half as fast to compress.
    Lzfse,
    /// Like LZBITMAP in size, but slower.
    Lzvn,
}

/// A compression algorithm that fully determines the on-disk format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedAlgorithm {
    /// Use the LZBITMAP format.
    Lzbitmap,
    /// Use the LZFSE format.
    Lzfse,
    /// Use the LZVN format.
    Lzvn,
}

impl Algorithm {
    fn explicit(self) -> Option<ResolvedAlgorithm> {
        match self {
            Algorithm::Auto => None,
            Algorithm::Lzbitmap => Some(ResolvedAlgorithm::Lzbitmap),
            Algorithm::Lzfse => Some(ResolvedAlgorithm::Lzfse),
            Algorithm::Lzvn => Some(ResolvedAlgorithm::Lzvn),
        }
    }
}

impl ResolvedAlgorithm {
    const ALL: [Self; 3] = [Self::Lzfse, Self::Lzbitmap, Self::Lzvn];

    fn libcompression_id(self) -> u32 {
        match self {
            Self::Lzbitmap => 0x702,
            Self::Lzfse => 0x801,
            // Not in the public header, but libcompression implements LZVN under this id.
            Self::Lzvn => 0x900,
        }
    }

    /// decmpfs compression types for data in the xattr and in the resource fork.
    fn decmpfs_types(self) -> (u32, u32) {
        match self {
            Self::Lzvn => (7, 8),
            Self::Lzfse => (11, 12),
            Self::Lzbitmap => (13, 14),
        }
    }

    /// Byte that marks a block stored uncompressed, for formats that have one.
    fn raw_prefix(self) -> Option<u8> {
        match self {
            Self::Lzvn => Some(0x06),
            Self::Lzfse | Self::Lzbitmap => None,
        }
    }
}

fn compress_block(alg: ResolvedAlgorithm, src: &[u8]) -> Option<Vec<u8>> {
    let id = alg.libcompression_id();
    let mut scratch = vec![0u8; sys::encode_scratch_size(id).max(1)];
    let mut dst = vec![0u8; src.len() + 1024];
    let n = sys::encode(id, &mut dst, src, &mut scratch);
    if n > 0 && n < src.len() + 1 {
        dst.truncate(n);
        return Some(dst);
    }
    match alg.raw_prefix() {
        Some(p) => {
            let mut raw = Vec::with_capacity(src.len() + 1);
            raw.push(p);
            raw.extend_from_slice(src);
            Some(raw)
        }
        None if n > 0 => {
            dst.truncate(n);
            Some(dst)
        }
        None => None,
    }
}

/// Result of attempting a planned operation.
pub enum Outcome<'d> {
    /// `prepared` is `None` in a dry run.
    Compressed {
        /// Replacement prepared for installation, or absent in a dry run.
        prepared: Option<Prepared<'d>>,
        /// Allocated bytes reported for the prepared replacement.
        new_alloc: u64,
        /// Compression algorithm selected for this operation.
        algorithm: ResolvedAlgorithm,
    },
    /// The proposed compression did not reduce allocation enough.
    NotWorthIt,
    /// The sampled native read cost exceeded the configured limit.
    AccessBudgetExceeded {
        /// Random, in percent.
        random_percent: f64,
        /// Sequential, in percent.
        sequential_percent: f64,
    },
    /// The sampled access and resource costs outweigh the allocation reduction.
    CostRejected,
    /// A dry run cannot measure a compressed copy without writing a temporary file.
    AccessUnmeasured,
}

/// A compressed copy of a file with the file's metadata, not yet in place of the file.
pub struct Prepared<'d> {
    tmp: Tmp<'d>,
    /// The compressed copy, under a temporary name only this process uses.
    pub fd: OwnedFd,
    /// The compressed copy's identity once it was complete.
    pub id: Identity,
    /// BLAKE3 of the logical content the copy was made from, verified
    /// by reading the copy back. Recorded in the journal so recovery
    /// can verify content before settling an interrupted operation.
    pub content_hash: [u8; 32],
    orig: OwnedFd,
    action: veliqo_domain::certificate::CertificateAction,
    durability: veliqo_domain::certificate::Durability,
}

impl Prepared<'_> {
    /// Puts the compressed copy in place of `f`. Returns how it went and, if `keep_open`, the
    /// replaced file, still open.
    pub fn commit(self, f: &File, keep_open: bool) -> io::Result<(Replaced, Option<OwnedFd>)> {
        drop(self.fd);
        self.tmp.replace_for(
            &f.name,
            self.orig,
            f.into(),
            keep_open,
            self.action,
            self.durability,
        )
    }
}

/// Configuration for this operation.
pub struct Settings {
    /// Compression algorithm selected for this operation.
    pub algorithm: Algorithm,
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Compression must save at least this share of the allocated size.
    pub min_saving: f64,
    /// Order the compressed data before the swap even on power loss, at about 1 ms per file.
    pub durable: bool,
    /// Max read overhead, in percent.
    pub max_read_overhead_percent: Option<f64>,
}

/// Bounded native reads used only when the caller requests an access budget.
fn read_sample(fd: &OwnedFd, size: u64) -> io::Result<(u128, u128)> {
    let mut buffer = vec![0u8; BLOCK];
    let start = Instant::now();
    let mut state = 0x1234_5678_u64;
    let len = size.min(4096) as usize;
    for _ in 0..32 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let offset = state % (size - len as u64 + 1);
        if pread_full(fd, &mut buffer[..len], offset)? != len {
            return Err(replace::changed());
        }
    }
    let random = start.elapsed().as_nanos().max(1);
    let start = Instant::now();
    let mut offset = 0;
    let end = size.min(1024 * 1024);
    while offset < end {
        let len = (end - offset).min(BLOCK as u64) as usize;
        if pread_full(fd, &mut buffer[..len], offset)? != len {
            return Err(replace::changed());
        }
        offset += len as u64;
    }
    Ok((random, start.elapsed().as_nanos().max(1)))
}

fn overhead_percent(original: u128, compressed: u128) -> f64 {
    ((compressed as f64 / original.max(1) as f64) - 1.0) * 100.0
}

fn measure_access(
    original: &OwnedFd,
    compressed: &OwnedFd,
    size: u64,
) -> io::Result<AccessMeasurement> {
    for fd in [original, compressed] {
        // F_NOCACHE is advisory; device and kernel caches may still affect the sample.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_NOCACHE, 1) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut before = [(0, 0); 5];
    let mut after = [(0, 0); 5];
    for i in 0..5 {
        if i % 2 == 0 {
            before[i] = read_sample(original, size)?;
            after[i] = read_sample(compressed, size)?;
        } else {
            after[i] = read_sample(compressed, size)?;
            before[i] = read_sample(original, size)?;
        }
    }
    let median = |samples: [(u128, u128); 5], random: bool| {
        let mut values = samples.map(|s| if random { s.0 } else { s.1 });
        values.sort_unstable();
        values[2]
    };
    Ok(AccessMeasurement {
        random_before_ns: median(before, true),
        random_after_ns: median(after, true),
        sequential_before_ns: median(before, false),
        sequential_after_ns: median(after, false),
    })
}

fn pread_full(fd: &OwnedFd, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let n = unsafe {
            libc::pread(
                fd.as_raw_fd(),
                buf[done..].as_mut_ptr().cast(),
                buf.len() - done,
                (offset + done as u64) as i64,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            break;
        }
        done += n as usize;
    }
    Ok(done)
}

fn set_payload_xattr(
    submitted: &AtomicU64,
    fd: std::os::fd::RawFd,
    name: &std::ffi::CStr,
    value: &[u8],
    position: u32,
    flags: i32,
) -> io::Result<()> {
    #[cfg(test)]
    crate::faults::check(crate::faults::Point::Write)?;
    sys::set_xattr(fd, name, value, position, flags)?;
    submitted.fetch_add(value.len() as u64, Ordering::Relaxed);
    Ok(())
}

fn pwrite_full(fd: &OwnedFd, buf: &[u8], offset: u64, submitted: &AtomicU64) -> io::Result<()> {
    #[cfg(test)]
    crate::faults::check(crate::faults::Point::Write)?;
    let mut done = 0;
    while done < buf.len() {
        let n = unsafe {
            libc::pwrite(
                fd.as_raw_fd(),
                buf[done..].as_ptr().cast(),
                buf.len() - done,
                (offset + done as u64) as i64,
            )
        };
        if n < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "file accepted no more data",
            ));
        }
        done += n as usize;
        submitted.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(())
}

fn no_cache(fd: &OwnedFd) {
    unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_NOCACHE, 1) };
}

/// Round a byte count up to the APFS allocation block size.
pub fn allocated(bytes: u64) -> u64 {
    bytes.div_ceil(sys::BLOCK_SIZE) * sys::BLOCK_SIZE
}

#[derive(Debug)]
struct CodecMeasurement {
    algorithm: ResolvedAlgorithm,
    compressed_bytes: usize,
    encode_ns: u128,
    decode_ns: u128,
}

/// Read a bounded set of distinct blocks, including the end of the file.
fn codec_samples(fd: &OwnedFd, size: u64) -> io::Result<Vec<Vec<u8>>> {
    let count = size.div_ceil(BLOCK as u64);
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut picks = vec![0, count / 2, count - 1];
    picks.dedup();
    picks
        .into_iter()
        .map(|block| {
            let offset = block * BLOCK as u64;
            let len = (size - offset).min(BLOCK as u64) as usize;
            let mut buf = vec![0; len];
            if pread_full(fd, &mut buf, offset)? != len {
                return Err(replace::changed());
            }
            Ok(buf)
        })
        .collect()
}

/// Measure the same blocks for each codec. Reject formats that cannot round trip
/// through the native decoder or do not meet the sampled saving requirement.
fn measure_codec(
    algorithm: ResolvedAlgorithm,
    samples: &[Vec<u8>],
    min_saving: f64,
) -> Option<CodecMeasurement> {
    let start = Instant::now();
    let encoded = samples
        .iter()
        .map(|b| compress_block(algorithm, b))
        .collect::<Option<Vec<_>>>()?;
    let encode_ns = start.elapsed().as_nanos();
    let compressed_bytes: usize = encoded.iter().map(Vec::len).sum();
    let raw_bytes: usize = samples.iter().map(Vec::len).sum();
    if raw_bytes == 0 || compressed_bytes as f64 > raw_bytes as f64 * (1.0 - min_saving) {
        return None;
    }
    let id = algorithm.libcompression_id();
    let mut scratch = vec![0; sys::decode_scratch_size(id).max(1)];
    let mut output = vec![0; BLOCK];
    let decode = |index: usize, output: &mut [u8], scratch: &mut [u8]| {
        let src = &encoded[index];
        let dst = &mut output[..samples[index].len()];
        if algorithm == ResolvedAlgorithm::Lzvn
            && src.len() == dst.len() + 1
            && src.first() == Some(&0x06)
        {
            dst.copy_from_slice(&src[1..]);
            dst.len()
        } else {
            sys::decode(id, dst, src, scratch)
        }
    };
    for (index, sample) in samples.iter().enumerate() {
        if decode(index, &mut output, &mut scratch) != sample.len()
            || output[..sample.len()] != sample[..]
        {
            return None;
        }
    }
    let mut times = [0; 3];
    for time in &mut times {
        let start = Instant::now();
        for _ in 0..4 {
            for (index, sample) in samples.iter().enumerate() {
                if decode(index, &mut output, &mut scratch) != sample.len() {
                    return None;
                }
                std::hint::black_box(&output);
            }
        }
        *time = start.elapsed().as_nanos();
    }
    times.sort_unstable();
    Some(CodecMeasurement {
        algorithm,
        compressed_bytes,
        encode_ns,
        decode_ns: times[1],
    })
}

/// Keep the native decode guard, then compare projected costs of eligible codecs.
/// Sample timings are elapsed worker time, not measured CPU or energy.
fn select_codec(
    measurements: &[CodecMeasurement],
    sample_bytes: u64,
    file_bytes: u64,
    rates: Rates,
    decode_tolerance_percent: u8,
) -> Option<ResolvedAlgorithm> {
    let fastest = measurements.iter().map(|m| m.decode_ns).min()?;
    if sample_bytes == 0 {
        return None;
    }
    let project = |value: u128| {
        value
            .saturating_mul(u128::from(file_bytes))
            .div_ceil(u128::from(sample_bytes))
            .min(u128::from(u64::MAX)) as u64
    };
    measurements
        .iter()
        .filter(|m| {
            m.decode_ns.saturating_mul(100)
                <= fastest.saturating_mul(100 + u128::from(decode_tolerance_percent))
        })
        .map(|m| {
            let compressed = project(m.compressed_bytes as u128);
            let costs = Costs {
                reclaimable_bytes: Some(Observation::projected(
                    file_bytes.saturating_sub(compressed),
                    25,
                )),
                worker_ns: Some(Observation::projected(project(m.encode_ns), 50)),
                submitted_bytes: Some(Observation::projected(compressed, 25)),
                temporary_bytes: Some(Observation::projected(compressed, 25)),
                ..Default::default()
            };
            (m.algorithm, efficiency::score(&costs, rates).net_bytes, m)
        })
        .filter(|(_, score, _)| *score > 0)
        .min_by_key(|(alg, score, m)| {
            (
                std::cmp::Reverse(*score),
                m.compressed_bytes,
                m.encode_ns,
                *alg as u8,
            )
        })
        .map(|(algorithm, _, _)| algorithm)
}

fn auto_codec(
    fd: &OwnedFd,
    size: u64,
    min_saving: f64,
    rates: Rates,
    decode_tolerance_percent: u8,
) -> io::Result<Option<ResolvedAlgorithm>> {
    let samples = codec_samples(fd, size)?;
    let sample_bytes = samples.iter().map(|b| b.len() as u64).sum();
    let measurements: Vec<_> = ResolvedAlgorithm::ALL
        .into_iter()
        .filter_map(|alg| measure_codec(alg, &samples, min_saving))
        .collect();
    Ok(select_codec(
        &measurements,
        sample_bytes,
        size,
        rates,
        decode_tolerance_percent,
    ))
}

/// Read-only estimate of allocation savings using the automatic codec's
/// bounded samples. It is not proof of physical space reclamation.
#[derive(Debug, Clone, Copy)]
pub struct AllocationForecast {
    /// Codec selected from the sampled content.
    pub algorithm: ResolvedAlgorithm,
    /// Projected reduction in per-file allocated bytes.
    pub predicted_savings_bytes: u64,
}

/// Estimate allocation before optimization without creating a temporary file.
/// The estimate uses the same bounded samples and codec selection as Auto.
pub fn predict_allocation(
    file: &std::fs::File,
    min_saving_percent: f64,
) -> io::Result<Option<AllocationForecast>> {
    use std::os::unix::fs::MetadataExt;
    if !min_saving_percent.is_finite() || !(0.0..=100.0).contains(&min_saving_percent) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid saving percentage",
        ));
    }
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > u32::MAX as u64 / 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported file",
        ));
    }
    let fd: OwnedFd = file.try_clone()?.into();
    let samples = codec_samples(&fd, metadata.len())?;
    let sample_bytes: u64 = samples.iter().map(|b| b.len() as u64).sum();
    if sample_bytes == 0 {
        return Ok(None);
    }
    let measurements: Vec<_> = ResolvedAlgorithm::ALL
        .into_iter()
        .filter_map(|alg| measure_codec(alg, &samples, min_saving_percent / 100.0))
        .collect();
    let Some(algorithm) = select_codec(
        &measurements,
        sample_bytes,
        metadata.len(),
        Rates::default(),
        10,
    ) else {
        return Ok(None);
    };
    let encoded = measurements
        .iter()
        .find(|m| m.algorithm == algorithm)
        .expect("selected codec was measured")
        .compressed_bytes as u128;
    let projected = encoded
        .saturating_mul(u128::from(metadata.len()))
        .div_ceil(u128::from(sample_bytes))
        .min(u128::from(u64::MAX)) as u64;
    let blocks = metadata.len().div_ceil(BLOCK as u64);
    let overhead = 20u64.saturating_add(blocks.saturating_mul(4));
    let projected_alloc = allocated(projected.saturating_add(overhead));
    Ok(Some(AllocationForecast {
        algorithm,
        predicted_savings_bytes: metadata
            .blocks()
            .saturating_mul(512)
            .saturating_sub(projected_alloc),
    }))
}

/// Whether three sample blocks spread over a large file show that compressing it is not worth it.
/// Returns false for files of fewer than 16 blocks without reading them.
fn sample_says_incompressible(
    fd: &OwnedFd,
    s: &Settings,
    alg: ResolvedAlgorithm,
    nblocks: u64,
) -> io::Result<bool> {
    if nblocks < 16 {
        return Ok(false);
    }
    let picks = [0, nblocks / 2, nblocks - 2];
    let blocks: Vec<Vec<u8>> = picks
        .iter()
        .map(|&b| {
            let mut buf = vec![0u8; BLOCK];
            let n = pread_full(fd, &mut buf, b * BLOCK as u64)?;
            buf.truncate(n);
            Ok(buf)
        })
        .collect::<io::Result<_>>()?;
    let raw: usize = blocks.iter().map(Vec::len).sum();
    let compressed: usize = blocks
        .par_iter()
        .map(|b| compress_block(alg, b).map_or(b.len(), |c| c.len()))
        .sum();
    Ok(compressed as f64 > raw as f64 * (1.0 - s.min_saving))
}

/// Makes a compressed copy of the file `f` in `dir`, if that is worth it.
pub fn prepare<'d>(dir: &'d DirFd<'d>, f: &File, s: &Settings) -> io::Result<Outcome<'d>> {
    prepare_with_policy(dir, f, s, Rates::default(), &AtomicU64::new(0))
}

/// Count only successful payload submissions, including abandoned temporary copies.
pub fn prepare_with_policy<'d>(
    dir: &'d DirFd<'d>,
    f: &File,
    s: &Settings,
    rates: Rates,
    submitted: &AtomicU64,
) -> io::Result<Outcome<'d>> {
    prepare_with_prediction(dir, f, s, rates, submitted, None)
}

/// Use measured codec costs with a workload dependent decode tolerance.
pub fn prepare_with_prediction<'d>(
    dir: &'d DirFd<'d>,
    f: &File,
    s: &Settings,
    rates: Rates,
    submitted: &AtomicU64,
    prediction: Option<AccessPrediction>,
) -> io::Result<Outcome<'d>> {
    let started = Instant::now();
    if !s.min_saving.is_finite() || !(0.0..=1.0).contains(&s.min_saving) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid minimum saving",
        ));
    }
    if s.max_read_overhead_percent
        .is_some_and(|v| !v.is_finite() || v < 0.0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid read overhead budget",
        ));
    }
    let fd = dir.open_file(&f.name)?;
    replace::unchanged_file(&fd, f)?;
    no_cache(&fd);
    let meta = Meta::read(&fd, f)?;
    let nblocks = f.size.div_ceil(BLOCK as u64);
    if f.size > u32::MAX as u64 / 2 {
        return Err(unsupported("too large"));
    }
    if nblocks == 0 {
        return Ok(Outcome::NotWorthIt);
    }
    let alg = match s.algorithm.explicit() {
        Some(alg) => alg,
        None => match auto_codec(
            &fd,
            f.size,
            s.min_saving,
            rates,
            prediction.map_or(10, AccessPrediction::decode_tolerance_percent),
        )? {
            Some(alg) => alg,
            None => return Ok(Outcome::NotWorthIt),
        },
    };
    if s.algorithm != Algorithm::Auto && sample_says_incompressible(&fd, s, alg, nblocks)? {
        return Ok(Outcome::NotWorthIt);
    }
    let (inline_type, rfork_type) = alg.decmpfs_types();
    let header_len = 4 * (nblocks + 1);
    let max_compressed = (f.alloc as f64 * (1.0 - s.min_saving)) as u64;

    let mut tmp: Option<(Tmp, OwnedFd)> = None;
    let mut offsets: Vec<u32> = Vec::with_capacity(nblocks as usize + 1);
    let mut pending: Vec<u8> = Vec::new();
    let mut written_rfork = header_len;
    let mut total_compressed = 0u64;
    let mut single_block: Option<Vec<u8>> = None;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BLOCK * CHUNK_BLOCKS];
    let mut offset = 0u64;
    while offset < f.size {
        let want = ((f.size - offset) as usize).min(buf.len());
        let n = pread_full(&fd, &mut buf[..want], offset)?;
        if n != want {
            return Err(replace::changed());
        }
        hasher.update(&buf[..n]);
        let blocks: Vec<Vec<u8>> = buf[..n]
            .par_chunks(BLOCK)
            .map(|b| compress_block(alg, b))
            .collect::<Option<_>>()
            .ok_or_else(|| unsupported("block did not compress"))?;
        offset += n as u64;
        for b in blocks {
            total_compressed += b.len() as u64;
            offsets.push((header_len + total_compressed - b.len() as u64) as u32);
            if nblocks == 1 {
                single_block = Some(b);
            } else {
                pending.extend_from_slice(&b);
            }
        }
        let ratio_so_far = total_compressed as f64 / offset as f64;
        if total_compressed > max_compressed
            || (offset >= 2 * (BLOCK * CHUNK_BLOCKS) as u64 && ratio_so_far > 1.0 - s.min_saving)
        {
            return Ok(Outcome::NotWorthIt);
        }
        if !s.dry_run && pending.len() >= 8 << 20 {
            if tmp.is_none() {
                tmp = Some(create_tmp(dir)?);
            }
            let Some((_, tfd)) = &tmp else {
                return Err(io::Error::other("missing compression temp file"));
            };
            set_payload_xattr(
                submitted,
                tfd.as_raw_fd(),
                sys::XATTR_RESOURCE_FORK,
                &pending,
                written_rfork as u32,
                libc::XATTR_SHOWCOMPRESSION,
            )?;
            written_rfork += pending.len() as u64;
            pending.clear();
        }
    }
    offsets.push((header_len + total_compressed) as u32);

    let inline = single_block.as_ref().is_some_and(|b| b.len() <= MAX_INLINE);
    let new_alloc = match &single_block {
        Some(b) if inline && 16 + b.len() <= EMBEDDED_XATTR => 0,
        _ if inline => sys::BLOCK_SIZE,
        _ => allocated(header_len + total_compressed),
    };
    if new_alloc + sys::BLOCK_SIZE > f.alloc || new_alloc > max_compressed {
        return Ok(Outcome::NotWorthIt);
    }
    if s.dry_run {
        if s.max_read_overhead_percent.is_some() {
            return Ok(Outcome::AccessUnmeasured);
        }
        return Ok(Outcome::Compressed {
            prepared: None,
            new_alloc,
            algorithm: alg,
        });
    }

    let (tmp, tfd) = match tmp {
        Some(t) => t,
        None => create_tmp(dir)?,
    };
    let raw = tfd.as_raw_fd();
    let mut decmpfs = Vec::with_capacity(16 + MAX_INLINE);
    decmpfs.extend_from_slice(b"fpmc");
    decmpfs.extend_from_slice(&(if inline { inline_type } else { rfork_type }).to_le_bytes());
    decmpfs.extend_from_slice(&f.size.to_le_bytes());
    if inline {
        let b = single_block
            .as_ref()
            .ok_or_else(|| io::Error::other("missing inline compressed block"))?;
        decmpfs.extend_from_slice(b);
    } else {
        if let Some(b) = single_block {
            pending = b;
        }
        if !pending.is_empty() {
            set_payload_xattr(
                submitted,
                raw,
                sys::XATTR_RESOURCE_FORK,
                &pending,
                written_rfork as u32,
                libc::XATTR_SHOWCOMPRESSION,
            )?;
        }
        let table: Vec<u8> = offsets.iter().flat_map(|o| o.to_le_bytes()).collect();
        set_payload_xattr(
            submitted,
            raw,
            sys::XATTR_RESOURCE_FORK,
            &table,
            0,
            libc::XATTR_SHOWCOMPRESSION,
        )?;
    }
    set_payload_xattr(
        submitted,
        raw,
        sys::XATTR_DECMPFS,
        &decmpfs,
        0,
        libc::XATTR_SHOWCOMPRESSION,
    )?;
    sys::fchflags(raw, libc::UF_COMPRESSED)?;

    // Read the new file back through the kernel's decompression. An unsupported or malformed
    // compression type would silently read as zeros or as an empty file.
    if !replace::same_contents(&tfd, &fd, f.size)? {
        return Err(io::Error::other(
            "compressed copy does not read back identically",
        ));
    }

    meta.apply(&tfd, true)?;
    // Otherwise the data read may mix versions of the file.
    replace::unchanged_file(&fd, f)?;
    // The compressed data must reach the disk before the copy replaces the original. Without a
    // barrier, the drive may still write it after the swap, which only matters on power loss.
    if s.durable {
        sys::barrier_fsync(raw)?;
    } else {
        sys::fsync(raw)?;
    }
    if let Some(budget) = s.max_read_overhead_percent {
        let access = measure_access(&fd, &tfd, f.size)?;
        if access.exceeds_budget(budget) {
            return Ok(Outcome::AccessBudgetExceeded {
                random_percent: overhead_percent(access.random_before_ns, access.random_after_ns),
                sequential_percent: overhead_percent(
                    access.sequential_before_ns,
                    access.sequential_after_ns,
                ),
            });
        }
        let allocation = sys::fd_file_attrs(raw).ok().map(|attrs| attrs.alloc);
        let costs = Costs {
            reclaimable_bytes: Some(match allocation {
                Some(bytes) => Observation::measured(f.alloc.saturating_sub(bytes)),
                None => Observation::projected(f.alloc.saturating_sub(new_alloc), 25),
            }),
            worker_ns: Some(Observation::measured(
                started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
            )),
            submitted_bytes: Some(Observation::measured(total_compressed.saturating_add(
                if inline {
                    16
                } else {
                    header_len.saturating_add(16)
                },
            ))),
            temporary_bytes: allocation.map(Observation::measured),
            ..Default::default()
        };
        if access.score(costs, rates).net_bytes <= 0 {
            return Ok(Outcome::CostRejected);
        }
        replace::unchanged_file(&fd, f)?;
    }
    let id = Identity::of(&tfd)?;
    let new_alloc = sys::fd_file_attrs(raw).map_or(new_alloc, |a| a.alloc);
    Ok(Outcome::Compressed {
        prepared: Some(Prepared {
            tmp,
            fd: tfd,
            id,
            content_hash: *hasher.finalize().as_bytes(),
            orig: fd,
            action: veliqo_domain::certificate::CertificateAction::Compress,
            durability: if s.durable {
                veliqo_domain::certificate::Durability::Barrier
            } else {
                veliqo_domain::certificate::Durability::Synchronized
            },
        }),
        new_alloc,
        algorithm: alg,
    })
}

/// How materializing a file went.
pub enum MaterializeOutcome<'d> {
    /// `prepared` is `None` in a dry run.
    Materialized {
        /// Replacement prepared for installation, or absent in a dry run.
        prepared: Option<Prepared<'d>>,
        /// Allocated bytes before materialization.
        before_alloc: u64,
        /// Allocated bytes after materialization.
        new_alloc: u64,
    },
    /// The file is neither compressed nor sharing blocks, so it is already
    /// independent and holds no compressed data.
    NotShareable,
}

/// Free space kept aside while materializing, for metadata and concurrent writers.
const MATERIALIZE_MARGIN: u64 = 8 << 20;
const MATERIALIZE_BUFFER: usize = 1 << 20;

/// Whether `free` bytes are enough to materialize a file of `size` bytes
/// safely, keeping [`MATERIALIZE_MARGIN`] in reserve. Overflow of the
/// requirement refuses (fail-closed): a huge file can never wrap the
/// requirement into looking satisfiable.
/// (Pure function, so the disk-full boundary is testable without filling
/// a volume.)
pub(crate) fn materialize_space_sufficient(free: u64, size: u64) -> bool {
    size.checked_add(MATERIALIZE_MARGIN)
        .is_some_and(|need| free >= need)
}

/// Copies the logical content of `f` into an independent plain file next to
/// it, verifying the copy before it may replace the original.
///
/// This reverses transparent compression (reads go through the kernel's
/// decompression) and separates shared extents (the copy has private blocks).
/// The result is the same logical content that applications see. The original
/// stays in place until `Prepared::commit` swaps the verified copy in.
pub fn prepare_materialization<'d>(
    dir: &'d DirFd<'d>,
    f: &File,
    s: &Settings,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> io::Result<MaterializeOutcome<'d>> {
    prepare_materialization_with_counter(dir, f, s, cancelled, &AtomicU64::new(0))
}

/// Prepare a verified copy for materialization. The counter tracks submitted bytes; cancellation is checked cooperatively. The caller must commit or drop the returned preparation.
pub fn prepare_materialization_with_counter<'d>(
    dir: &'d DirFd<'d>,
    f: &File,
    s: &Settings,
    cancelled: &(dyn Fn() -> bool + Sync),
    submitted: &AtomicU64,
) -> io::Result<MaterializeOutcome<'d>> {
    if !f.is_compressed() && !f.may_share_blocks() {
        return Ok(MaterializeOutcome::NotShareable);
    }
    let fd = dir.open_file(&f.name)?;
    replace::unchanged_file(&fd, f)?;
    no_cache(&fd);
    let meta = Meta::read(&fd, f)?;
    if s.dry_run {
        return Ok(MaterializeOutcome::Materialized {
            prepared: None,
            before_alloc: f.alloc,
            new_alloc: allocated(f.size),
        });
    }
    let free = sys::free_space(&dir.dir.path)?;
    if !materialize_space_sufficient(free, f.size) {
        return Err(io::Error::other(
            "not enough free space to materialize the file safely",
        ));
    }
    let (tmp, tfd) = create_tmp(dir)?;
    let mut buffer = vec![0u8; MATERIALIZE_BUFFER];
    let mut source_hash = blake3::Hasher::new();
    let mut offset = 0u64;
    while offset < f.size {
        if cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let want = ((f.size - offset) as usize).min(buffer.len());
        let n = pread_full(&fd, &mut buffer[..want], offset)?;
        if n != want {
            return Err(replace::changed());
        }
        source_hash.update(&buffer[..n]);
        pwrite_full(&tfd, &buffer[..n], offset, submitted)?;
        offset += n as u64;
    }
    // A writer could have changed the original while it was being copied.
    replace::unchanged_file(&fd, f)?;
    if !replace::same_contents(&tfd, &fd, f.size)? {
        return Err(io::Error::other(
            "materialized copy does not read back identically",
        ));
    }
    // The copy is plain data; this clears a compression flag and carries the
    // original metadata over.
    meta.apply(&tfd, false)?;
    replace::unchanged_file(&fd, f)?;
    let raw = tfd.as_raw_fd();
    if s.durable {
        sys::barrier_fsync(raw)?;
    } else {
        sys::fsync(raw)?;
    }
    let id = Identity::of(&tfd)?;
    let new_alloc = sys::fd_file_attrs(raw).map_or(allocated(f.size), |a| a.alloc);
    Ok(MaterializeOutcome::Materialized {
        prepared: Some(Prepared {
            tmp,
            fd: tfd,
            id,
            content_hash: *source_hash.finalize().as_bytes(),
            orig: fd,
            action: veliqo_domain::certificate::CertificateAction::Materialize,
            durability: if s.durable {
                veliqo_domain::certificate::Durability::Barrier
            } else {
                veliqo_domain::certificate::Durability::Synchronized
            },
        }),
        before_alloc: f.alloc,
        new_alloc,
    })
}

fn create_tmp<'d>(dir: &'d DirFd<'d>) -> io::Result<(Tmp<'d>, OwnedFd)> {
    let (tmp, fd) = Tmp::new_file(dir)?;
    no_cache(&fd);
    Ok((tmp, fd))
}

#[cfg(test)]
#[path = "compress_tests.rs"]
pub(crate) mod tests;
