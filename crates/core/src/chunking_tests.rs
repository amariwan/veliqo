use super::*;

fn payload(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect()
}

#[test]
fn invalid_parameters_are_rejected() {
    for (min, avg, max) in [(0, 8, 16), (16, 8, 32), (8, 16, 8), (8, 12, 16)] {
        assert_eq!(
            Params::new(min, avg, max),
            Err(InvalidParams),
            "{min}/{avg}/{max}"
        );
    }
    assert!(Params::new(8, 8, 8).is_ok());
}

#[test]
fn chunks_cover_the_input_and_respect_the_bounds() {
    let data = payload(1, 1 << 20);
    let params = Params::default();
    let chunks = Chunker::chunks(params, &data);
    assert!(!chunks.is_empty());
    assert_eq!(chunks[0].offset, 0);
    for pair in chunks.windows(2) {
        assert_eq!(pair[0].end(), pair[1].offset, "chunks are contiguous");
    }
    assert_eq!(chunks.last().unwrap().end(), data.len() as u64);
    for chunk in &chunks[..chunks.len() - 1] {
        assert!(
            chunk.length >= params.min_size && chunk.length <= params.max_size,
            "{}",
            chunk.length
        );
    }
    assert!(chunks.last().unwrap().length <= params.max_size);
    assert!(
        chunks.len() as u64 > data.len() as u64 / params.max_size as u64,
        "more chunks than the maximum size would force"
    );
}

#[test]
fn chunking_is_deterministic_and_independent_of_feed_size() {
    let data = payload(2, 300_000);
    let params = Params::new(1024, 4096, 16 * 1024).unwrap();
    let whole = Chunker::chunks(params, &data);
    for split in [1usize, 7, 4096, 65_537] {
        let mut chunker = Chunker::new(params);
        let mut chunks = Vec::new();
        for piece in data.chunks(split) {
            chunker.push(piece, |chunk| chunks.push(chunk));
        }
        chunker.finish(|chunk| chunks.push(chunk));
        assert_eq!(chunks, whole, "split {split}");
    }
}

fn chunk_hashes(chunks: &[Chunk], data: &[u8]) -> std::collections::HashSet<[u8; 32]> {
    chunks
        .iter()
        .map(|chunk| {
            let range = chunk.offset as usize..chunk.end() as usize;
            *blake3::hash(&data[range]).as_bytes()
        })
        .collect()
}

#[test]
fn an_insertion_shifts_only_nearby_boundaries() {
    let data = payload(3, 1 << 20);
    let params = Params::default();
    let original_hashes = chunk_hashes(&Chunker::chunks(params, &data), &data);
    let mut shifted_data = payload(9, 1234);
    shifted_data.extend_from_slice(&data);
    let shifted_hashes = chunk_hashes(&Chunker::chunks(params, &shifted_data), &shifted_data);
    // A fixed-size chunker would match almost nothing after the insertion.
    let shared = shifted_hashes.intersection(&original_hashes).count();
    assert!(
        shared * 100 >= (shifted_hashes.len() - 1) * 80,
        "{shared} of {} shifted chunks survive",
        shifted_hashes.len()
    );
}

#[test]
fn invariants_hold_across_payloads_and_parameters() {
    let parameters = [
        Params::new(64, 256, 1024).unwrap(),
        Params::new(512, 2048, 16 * 1024).unwrap(),
        Params::default(),
    ];
    for seed in 0..12 {
        for len in [0usize, 1, 1000, 65_536, 300_000] {
            let data = payload(seed, len);
            for params in parameters {
                let chunks = Chunker::chunks(params, &data);
                let mut offset = 0;
                for (index, chunk) in chunks.iter().enumerate() {
                    assert_eq!(chunk.offset, offset, "contiguous");
                    assert!(chunk.length > 0);
                    assert!(chunk.length <= params.max_size);
                    if index + 1 < chunks.len() {
                        assert!(chunk.length >= params.min_size);
                    }
                    offset = chunk.end();
                }
                assert_eq!(offset, len as u64, "covers the input");
            }
        }
    }
}

#[test]
fn invalid_parameters_explain_the_constraint() {
    let message = InvalidParams.to_string();
    assert!(message.contains("min") && message.contains("avg") && message.contains("max"));
}

#[test]
fn the_mask_switches_at_the_average_size() {
    let params = Params::new(2, 4, 8).unwrap();
    // Two-bit average: strict mask has 4 bits, loose mask has none.
    assert_eq!(params.mask_for(1), mask(4));
    assert_eq!(params.mask_for(3), mask(4));
    assert_eq!(params.mask_for(4), mask(0));
    assert_eq!(params.mask_for(7), mask(0));
}

#[test]
fn parameter_fingerprints_are_stable_and_distinct() {
    // A change here invalidates cached chunk lists: update deliberately.
    assert_eq!(
        Params::default().fingerprint(),
        6_166_339_213_043_836_054u64
    );
    let other = Params::new(2 * 1024, 8 * 1024, 32 * 1024).unwrap();
    assert_ne!(Params::default().fingerprint(), other.fingerprint());
    assert_ne!(
        other.fingerprint(),
        Params::new(2 * 1024, 8 * 1024, 16 * 1024)
            .unwrap()
            .fingerprint()
    );
}

#[test]
fn chunk_boundaries_match_a_recorded_vector() {
    let data = payload(42, 4096);
    let chunks = Chunker::chunks(Params::new(64, 256, 1024).unwrap(), &data);
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    for chunk in &chunks {
        for value in [chunk.offset, u64::from(chunk.length)] {
            digest ^= value;
            digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    assert_eq!(chunks.len(), 14);
    assert_eq!(digest, 17_656_170_969_539_121_107u64);
}

#[test]
fn empty_input_has_no_chunks() {
    assert!(Chunker::chunks(Params::default(), &[]).is_empty());
}
