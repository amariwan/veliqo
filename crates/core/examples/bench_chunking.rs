//! Reproducible content-defined chunking benchmark.
//!
//! Run with `cargo run --release -p veliqo-core --example bench_chunking`.
//! `VELIQO_BENCH_BYTES` sets the deterministic payload size (default 64 MiB).
//! Reports throughput, chunk-size percentiles and how many chunks survive an
//! insertion, which is the property that fixed-size chunking lacks.

use std::collections::{HashMap, HashSet};
use std::time::Instant;
use veliqo_core::chunking::{Chunk, Chunker, Params};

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

fn hashes(chunks: &[Chunk], data: &[u8]) -> HashSet<[u8; 32]> {
    chunks
        .iter()
        .map(|chunk| {
            let range = chunk.offset as usize..chunk.end() as usize;
            *blake3::hash(&data[range]).as_bytes()
        })
        .collect()
}

fn percentiles(mut lengths: Vec<u32>) -> (u32, u32, u32, u32) {
    lengths.sort_unstable();
    let at = |percent: usize| lengths[(lengths.len() - 1) * percent / 100];
    let mean = lengths.iter().map(|&n| u64::from(n)).sum::<u64>() / lengths.len().max(1) as u64;
    (mean as u32, at(50), at(95), at(99))
}

// Hashes select candidates only. Compare the actual bytes before counting a
// match, including when every hash is deliberately forced to collide.
fn verified_bytes(source: &[u8], target: &[u8], force_collision: bool) -> (u64, u64) {
    let params = Params::default();
    let mut index: HashMap<[u8; 32], Vec<&[u8]>> = HashMap::new();
    let key = |bytes: &[u8]| {
        if force_collision {
            [0; 32]
        } else {
            *blake3::hash(bytes).as_bytes()
        }
    };
    for chunk in Chunker::chunks(params, source) {
        let bytes = &source[chunk.offset as usize..chunk.end() as usize];
        index.entry(key(bytes)).or_default().push(bytes);
    }
    let (mut matched, mut rejected) = (0, 0);
    for chunk in Chunker::chunks(params, target) {
        let bytes = &target[chunk.offset as usize..chunk.end() as usize];
        if let Some(candidates) = index.get(&key(bytes)) {
            for candidate in candidates {
                if *candidate == bytes {
                    matched += bytes.len() as u64;
                    break;
                }
                rejected += 1;
            }
        }
    }
    (matched, rejected)
}

fn reference_check() {
    let source = payload(0x5eed, 1 << 20);
    let mut target = payload(0xbeef, 64 << 10);
    target.extend_from_slice(&source);
    target.extend_from_slice(&payload(0xabcd, 64 << 10));
    let original = Chunker::chunks(Params::default(), &source);
    let reference: u64 = Chunker::chunks(Params::default(), &target)
        .iter()
        .filter_map(|chunk| {
            let bytes = &target[chunk.offset as usize..chunk.end() as usize];
            original
                .iter()
                .any(|other| &source[other.offset as usize..other.end() as usize] == bytes)
                .then_some(bytes.len() as u64)
        })
        .sum();
    let (normal, _) = verified_bytes(&source, &target, false);
    let (colliding, rejected) = verified_bytes(&source, &target, true);
    assert_eq!(normal, reference);
    assert_eq!(colliding, reference);
    assert!(rejected > 0);
    println!(
        "byte reference: matched={reference} bytes; forced false candidates rejected={rejected}"
    );
}

fn main() {
    reference_check();
    let len = std::env::var("VELIQO_BENCH_BYTES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 1 << 20)
        .unwrap_or(64 << 20);
    let data = payload(0x5eed, len);
    let params = Params::default();

    // Warm up the page cache and the branch predictor with a smaller pass.
    let _ = Chunker::chunks(params, &data[..(1 << 20).min(data.len())]);

    let start = Instant::now();
    let chunks = Chunker::chunks(params, &data);
    let elapsed = start.elapsed();
    let (mean, p50, p95, p99) = percentiles(chunks.iter().map(|chunk| chunk.length).collect());
    println!(
        "chunking: {} MiB in {:.3}s = {:.1} MiB/s, {} chunks",
        len >> 20,
        elapsed.as_secs_f64(),
        (len as f64 / (1 << 20) as f64) / elapsed.as_secs_f64().max(f64::EPSILON),
        chunks.len()
    );
    println!("chunk sizes: mean={mean} p50={p50} p95={p95} p99={p99} (bytes)");

    let mut shifted = payload(0xbeef, 64 * 1024);
    shifted.extend_from_slice(&data);
    let shifted_chunks = Chunker::chunks(params, &shifted);
    let original = hashes(&chunks, &data);
    let moved = hashes(&shifted_chunks, &shifted);
    let shared = moved.intersection(&original).count();
    println!(
        "after a 64 KiB insertion: {shared} of {} chunk contents still match ({:.1}%)",
        moved.len(),
        shared as f64 * 100.0 / moved.len().max(1) as f64
    );
}
