//! Reproducible content-defined chunking benchmark.
//!
//! Run with `cargo run --release -p veliqo-core --example bench_chunking`.
//! `VELIQO_BENCH_BYTES` sets the deterministic payload size (default 64 MiB).
//! Reports throughput, chunk-size percentiles and how many chunks survive an
//! insertion, which is the property that fixed-size chunking lacks.

use std::collections::HashSet;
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

fn main() {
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
