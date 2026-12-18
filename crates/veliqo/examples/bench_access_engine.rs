//! Compare individual and batched persistent profile lookups on a disposable index.
//! Run: cargo run --release -p veliqo --example bench_access_engine --locked
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

use std::{
    hint::black_box,
    io,
    time::{Duration, Instant, SystemTime},
};
use veliqo::{
    domain::{
        access::{AccessKind, AccessObservation},
        filesystem::FileId,
        fingerprint::FileFingerprint,
    },
    persistence::{ChunkIndex, IndexConfig},
    policy::{
        AccessEvidence,
        access::{AccessInput, predict_files},
    },
};

fn distribution(label: &str, samples: &mut [u128], files: usize) {
    samples.sort_unstable();
    let at = |n: usize| samples[(samples.len() - 1) * n / 1000];
    let elapsed: u128 = samples.iter().sum();
    println!(
        "{label}: {:.0} files/s; batch ns p50={} p95={} p99={} p99.9={}",
        files as f64 * 1e9 / elapsed.max(1) as f64,
        at(500),
        at(950),
        at(990),
        at(999)
    );
}

fn main() -> io::Result<()> {
    const FILES: usize = 8192;
    const BATCH: usize = 64;
    const ROUNDS: usize = 16;
    let sandbox = sandbox::Sandbox::new()?;
    let observed_at = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs() as i64
        - 60;
    let index = ChunkIndex::open(&IndexConfig::new(sandbox.path().join("index.sqlite")), 1)?;
    let files: Vec<_> = (0..FILES)
        .map(|id| FileFingerprint {
            id: FileId {
                volume: 1,
                file: id as u128 + 1,
            },
            length: 4096,
            modified: Some((1, 0)),
            change: Some((1, 0)),
        })
        .collect();
    for batch in files.chunks(1024) {
        let events: Vec<_> = batch
            .iter()
            .map(|file| AccessObservation {
                file: *file,
                at_unix_seconds: observed_at,
                kind: AccessKind::SequentialRead,
                bytes: 4096,
            })
            .collect();
        if index.record_accesses(&events)? != events.len() {
            return Err(io::Error::other("seed rejected"));
        }
    }
    // Prime the SQLite and OS caches. No device cache flush is attempted.
    let mut individual = Vec::new();
    let mut batched = Vec::new();
    for round in 0..=ROUNDS {
        for batch in files.chunks(BATCH) {
            let start = Instant::now();
            let mut single = Vec::with_capacity(batch.len());
            for file in batch {
                single.push(index.load_access_profiles(std::slice::from_ref(file))?[0]);
            }
            let single_time = start.elapsed().as_nanos();
            let start = Instant::now();
            let multiple = index.load_access_profiles(batch)?;
            let batch_time = start.elapsed().as_nanos();
            if single != multiple {
                return Err(io::Error::other("lookup results differ"));
            }
            black_box(multiple);
            if round > 0 {
                individual.push(single_time);
                batched.push(batch_time);
            }
        }
    }
    distribution("individual lookups, warm", &mut individual, FILES * ROUNDS);
    distribution("batched lookups, warm", &mut batched, FILES * ROUNDS);
    let evidence = AccessEvidence {
        accessed: None,
        modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        changed: None,
        now: SystemTime::now(),
    };
    let start = Instant::now();
    let (predictions, error) = predict_files(
        files.iter().map(|file| AccessInput {
            file: Some(*file),
            id: Some(file.id),
            evidence,
            history: None,
        }),
        |keys| index.load_access_profiles(keys),
    );
    if let Some(error) = error {
        return Err(error);
    }
    black_box(predictions);
    println!(
        "prediction pipeline: {:.0} files/s",
        FILES as f64 / start.elapsed().as_secs_f64()
    );
    Ok(())
}
