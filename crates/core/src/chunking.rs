//! Content-defined chunking for candidate discovery.
//!
//! This is a FastCDC-style gear hash with normalized chunking, as described by
//! Xia et al. (USENIX ATC 2016). Boundaries depend on the bytes before them, so
//! inserting data shifts at most the chunks around the insertion instead of
//! every following boundary, which is what makes partial redundancy visible.
//!
//! Chunking is read-only analysis. Equal chunks are a candidate signal only:
//! they never authorize deduplication, which still needs native range
//! comparison and identity checks.

/// Sizes of the chunks a [`Chunker`] produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// Minimum eligible file size in bytes.
    pub min_size: u32,
    /// Target average chunk size in bytes.
    pub avg_size: u32,
    /// Upper bound on a chunk size in bytes.
    pub max_size: u32,
    mask_strict: u64,
    mask_loose: u64,
}

/// A parameter set that violates the invariants `min <= avg <= max` (with a
/// power-of-two average) or the `u32` chunk limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidParams;

impl std::fmt::Display for InvalidParams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("chunk sizes must satisfy 1 <= min <= avg <= max, avg a power of two")
    }
}

impl std::error::Error for InvalidParams {}

impl Params {
    /// Validates a parameter set. The average must be a power of two because
    /// the masks are derived from its bit length.
    pub const fn new(min_size: u32, avg_size: u32, max_size: u32) -> Result<Self, InvalidParams> {
        if min_size == 0
            || min_size > avg_size
            || avg_size > max_size
            || !avg_size.is_power_of_two()
        {
            return Err(InvalidParams);
        }
        let bits = avg_size.trailing_zeros();
        // Normalization level 2: cutting before the average is harder, after it
        // easier, which keeps the average near the requested value.
        let stricter = bits.saturating_add(2);
        let strict = if stricter > 63 { 63 } else { stricter };
        let loose = bits.saturating_sub(2);
        Ok(Self {
            min_size,
            avg_size,
            max_size,
            mask_strict: mask(strict),
            mask_loose: mask(loose),
        })
    }

    fn mask_for(&self, length: u32) -> u64 {
        if length < self.avg_size {
            self.mask_strict
        } else {
            self.mask_loose
        }
    }

    /// Identifies this algorithm and parameter set for cached fingerprints.
    ///
    /// Changing the chunker or any size invalidates cached chunk lists without
    /// touching cached whole-file hashes.
    pub fn fingerprint(&self) -> u64 {
        const ALGORITHM: u64 = 0x4643_4443_0000_0001; // "FCDC", version 1
        let mut value = ALGORITHM ^ mix(u64::from(self.min_size));
        value = mix(value ^ u64::from(self.avg_size));
        mix(value ^ u64::from(self.max_size))
    }
}

/// 2 KiB minimum, 8 KiB average and 64 KiB maximum, a common deduplication
/// shape. These are defaults, not measured optima.
const DEFAULT_PARAMS: Params = match Params::new(2 * 1024, 8 * 1024, 64 * 1024) {
    Ok(params) => params,
    Err(_) => panic!("default chunk parameters are invalid"),
};

impl Default for Params {
    fn default() -> Self {
        DEFAULT_PARAMS
    }
}

const fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

const fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

const fn gear_table() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut index = 0;
    while index < 256 {
        table[index] = mix(index as u64 ^ 0x5eed_1234);
        index += 1;
    }
    table
}

const GEAR: [u64; 256] = gear_table();

/// One chunk of a byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chunk {
    /// Starting byte offset in the file.
    pub offset: u64,
    /// Length in bytes.
    pub length: u32,
}

impl Chunk {
    /// Return the exclusive end offset of this chunk.
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(u64::from(self.length))
    }
}

/// Streaming chunker. Feeding the same bytes in any split produces the same
/// chunks, so a caller can process files without loading them into memory.
#[derive(Debug, Clone)]
pub struct Chunker {
    params: Params,
    hash: u64,
    position: u64,
    start: u64,
}

impl Chunker {
    /// Create a chunker using the validated size parameters.
    pub fn new(params: Params) -> Self {
        Self {
            params,
            hash: 0,
            position: 0,
            start: 0,
        }
    }

    /// Consumes `bytes`, emitting every chunk that ends inside them.
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(Chunk)) {
        for &byte in bytes {
            let length = (self.position - self.start) as u32 + 1;
            if length >= self.params.min_size {
                self.hash = (self.hash << 1).wrapping_add(GEAR[byte as usize]);
                if self.hash & self.params.mask_for(length) == 0 || length == self.params.max_size {
                    emit(Chunk {
                        offset: self.start,
                        length,
                    });
                    self.start = self.position + 1;
                    self.hash = 0;
                }
            }
            self.position += 1;
        }
    }

    /// Emits the final, possibly short, chunk.
    pub fn finish(&mut self, mut emit: impl FnMut(Chunk)) {
        if self.position > self.start {
            emit(Chunk {
                offset: self.start,
                length: (self.position - self.start) as u32,
            });
            self.start = self.position;
            self.hash = 0;
        }
    }

    /// Chunks one in-memory buffer.
    pub fn chunks(params: Params, bytes: &[u8]) -> Vec<Chunk> {
        let mut chunker = Self::new(params);
        let mut chunks = Vec::new();
        chunker.push(bytes, |chunk| chunks.push(chunk));
        chunker.finish(|chunk| chunks.push(chunk));
        chunks
    }
}

#[cfg(test)]
#[path = "chunking_tests.rs"]
mod tests;

#[cfg(kani)]
mod proofs {
    use super::*;

    const MAX_INPUT: usize = 8;

    fn params() -> Params {
        match Params::new(2, 4, 8) {
            Ok(params) => params,
            Err(_) => panic!("concrete parameters are valid"),
        }
    }

    /// Every emitted chunk is non-empty, within the maximum, contiguous with
    /// its predecessor, and together the chunks cover exactly the input. All
    /// chunks except the final short one respect the minimum.
    #[kani::proof]
    #[kani::unwind(12)]
    fn chunks_cover_the_input_within_bounds() {
        let bytes: [u8; MAX_INPUT] = kani::any();
        let length: usize = kani::any();
        kani::assume(length <= bytes.len());
        let params = params();
        let mut chunks = [Chunk {
            offset: 0,
            length: 0,
        }; MAX_INPUT];
        let mut count = 0usize;
        let mut chunker = Chunker::new(params);
        chunker.push(&bytes[..length], |chunk| {
            chunks[count] = chunk;
            count += 1;
        });
        chunker.finish(|chunk| {
            chunks[count] = chunk;
            count += 1;
        });
        let mut offset = 0u64;
        for index in 0..count {
            let chunk = chunks[index];
            assert_eq!(chunk.offset, offset);
            assert!(chunk.length > 0);
            assert!(chunk.length <= params.max_size);
            if index + 1 < count {
                assert!(chunk.length >= params.min_size);
            }
            offset = chunk.end();
        }
        assert_eq!(offset, length as u64);
    }

    /// Feeding the same bytes in any two pieces produces identical chunks:
    /// streaming does not change the result.
    #[kani::proof]
    #[kani::unwind(12)]
    fn chunking_is_independent_of_feed_split() {
        let bytes: [u8; MAX_INPUT] = kani::any();
        let length: usize = kani::any();
        let split: usize = kani::any();
        kani::assume(length <= bytes.len());
        kani::assume(split <= length);
        let params = params();
        let mut whole = [Chunk {
            offset: 0,
            length: 0,
        }; MAX_INPUT];
        let mut whole_count = 0usize;
        let mut direct = Chunker::new(params);
        direct.push(&bytes[..length], |chunk| {
            whole[whole_count] = chunk;
            whole_count += 1;
        });
        direct.finish(|chunk| {
            whole[whole_count] = chunk;
            whole_count += 1;
        });
        let mut fed = [Chunk {
            offset: 0,
            length: 0,
        }; MAX_INPUT];
        let mut fed_count = 0usize;
        let mut chunker = Chunker::new(params);
        chunker.push(&bytes[..split], |chunk| {
            fed[fed_count] = chunk;
            fed_count += 1;
        });
        chunker.push(&bytes[split..length], |chunk| {
            fed[fed_count] = chunk;
            fed_count += 1;
        });
        chunker.finish(|chunk| {
            fed[fed_count] = chunk;
            fed_count += 1;
        });
        assert_eq!(fed_count, whole_count);
        for index in 0..whole_count {
            assert_eq!(fed[index], whole[index]);
        }
    }
}
