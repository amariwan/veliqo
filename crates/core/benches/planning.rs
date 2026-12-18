//! Reproducible planning benchmark: hashing duplicate content with 1 vs N workers.
//!
//! Content is generated deterministically, so runs are comparable across hosts.
//! Run with `cargo bench -p veliqo-core`.

use criterion::{Criterion, criterion_group, criterion_main};
use std::fs;
use std::io;
use std::path::Path;
use veliqo_core::portable::{FileEntry, Scan, plan_bounded};
use veliqo_domain::filesystem::{Capabilities, FileStamp, FilesystemBackend, Support};

#[path = "../test_support/sandbox.rs"]
mod sandbox;
use sandbox::Sandbox;

const FILES: usize = 16;
const FILE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct BenchBackend;

impl FilesystemBackend for BenchBackend {
    fn capabilities(&self, _: &Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "bench".into(),
            deduplication: Support::Unsupported,
            compression: Support::Unsupported,
        })
    }

    fn stamp(&self, metadata: &fs::Metadata) -> FileStamp {
        FileStamp {
            id: None,
            length: metadata.len(),
            modified: metadata.modified().ok(),
            change: None,
        }
    }
}

/// Deterministic, non-trivial payload (an xorshift stream).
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

fn fixture() -> (Sandbox, Scan) {
    let dir = Sandbox::new().expect("create benchmark directory");
    let data = payload(0x5eed, FILE_BYTES);
    let mut files = Vec::with_capacity(FILES);
    for index in 0..FILES {
        let path = dir.path().join(format!("file-{index}.bin"));
        fs::write(&path, &data).unwrap();
        files.push(FileEntry {
            stamp: BenchBackend.stamp(&fs::metadata(&path).unwrap()),
            path,
        });
    }
    (
        dir,
        Scan {
            files,
            ..Default::default()
        },
    )
}

fn planning(c: &mut Criterion) {
    let (_dir, scan) = fixture();
    for workers in [1, 4] {
        c.bench_function(&format!("plan {workers} worker(s), {FILES} MiB"), |b| {
            b.iter(|| plan_bounded(&scan, &BenchBackend, &|| false, workers));
        });
    }
}

criterion_group!(benches, planning);
criterion_main!(benches);
