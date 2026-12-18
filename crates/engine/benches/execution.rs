//! Reproducible execution benchmark with a synthetic in-memory backend.
//!
//! The backend shares every target immediately, so the measurement is the
//! planner-to-executor overhead per target, not kernel or disk time:
//! validation, identity re-checks, counters and progress reporting.
//! Run with `cargo bench -p veliqo-engine --bench execution`.

use criterion::{Criterion, criterion_group, criterion_main};
use std::fs::Metadata;
use std::io;
use std::path::Path;
use veliqo_core::portable::{FileEntry, Plan, Scan};
use veliqo_domain::filesystem::{
    Capabilities, Deduplication, FileStamp, FilesystemBackend, Support,
};
use veliqo_domain::progress::NoProgress;
use veliqo_engine::portable::execute_with_progress;

const GROUPS: usize = 64;
const FILE_BYTES: u64 = 4096;

#[derive(Debug, Clone, Copy)]
struct BenchBackend;

impl FilesystemBackend for BenchBackend {
    fn capabilities(&self, _: &Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "bench".into(),
            deduplication: Support::Native,
            compression: Support::Unsupported,
        })
    }

    fn stamp(&self, _: &Metadata) -> FileStamp {
        unreachable!("the benchmark supplies stamps directly")
    }

    fn supports_direct_deduplication(&self) -> bool {
        true
    }

    fn deduplicate(
        &self,
        _: (&Path, &FileStamp),
        target: (&Path, &FileStamp),
    ) -> io::Result<Deduplication> {
        Ok(Deduplication::Shared {
            bytes: target.1.length,
        })
    }
}

fn fixture() -> (Scan, Plan) {
    let stamp = FileStamp {
        id: Some(veliqo_domain::filesystem::FileId { volume: 1, file: 1 }),
        length: FILE_BYTES,
        modified: None,
        change: None,
    };
    let files: Vec<FileEntry> = (0..GROUPS * 2)
        .map(|index| FileEntry {
            path: format!("file-{index}").into(),
            stamp: FileStamp {
                id: Some(veliqo_domain::filesystem::FileId {
                    volume: 1,
                    file: index as u128,
                }),
                ..stamp.clone()
            },
        })
        .collect();
    let groups = (0..GROUPS)
        .map(|group| vec![group * 2, group * 2 + 1])
        .collect();
    (
        Scan {
            files,
            ..Default::default()
        },
        Plan {
            groups,
            ..Default::default()
        },
    )
}

fn execution(c: &mut Criterion) {
    let (scan, plan) = fixture();
    c.bench_function(&format!("execute {GROUPS} groups"), |b| {
        b.iter(|| {
            execute_with_progress(
                &scan,
                &plan,
                &BenchBackend,
                false,
                &|| false,
                &mut NoProgress,
            )
        });
    });
}

criterion_group!(benches, execution);
criterion_main!(benches);
