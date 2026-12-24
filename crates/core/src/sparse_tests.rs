use super::*;
use crate::portable::sandbox::Sandbox;
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};
use veliqo_domain::filesystem::{Capabilities, FileId, StorageExtent, Support};

struct Mapped {
    extents: Option<Vec<StorageExtent>>,
    stamp_calls: AtomicUsize,
    drift: bool,
}

impl Mapped {
    fn new(extents: Vec<StorageExtent>) -> Self {
        Self {
            extents: Some(extents),
            stamp_calls: AtomicUsize::new(0),
            drift: false,
        }
    }
}

impl FilesystemBackend for Mapped {
    fn capabilities(&self, _: &Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "test".into(),
            deduplication: Support::Unsupported,
            compression: Support::Unsupported,
        })
    }
    fn stamp(&self, meta: &fs::Metadata) -> FileStamp {
        FileStamp {
            id: Some(FileId { volume: 1, file: 1 }),
            length: meta.len(),
            modified: meta.modified().ok(),
            change: Some((0, 0)),
        }
    }
    fn stamp_file(&self, file: &fs::File) -> io::Result<FileStamp> {
        let mut stamp = self.stamp(&file.metadata()?);
        if self.stamp_calls.fetch_add(1, Ordering::SeqCst) > 0 && self.drift {
            stamp.change = Some((1, 0));
        }
        Ok(stamp)
    }
    fn storage_extents(&self, _: &fs::File) -> io::Result<Option<Vec<StorageExtent>>> {
        Ok(self.extents.clone())
    }
}

fn extent(offset: u64, length: u64, shared: bool) -> StorageExtent {
    StorageExtent {
        offset,
        length,
        shared,
    }
}

fn limits() -> Limits {
    Limits {
        alignment: 4,
        max_read_bytes: 64,
        max_ranges: 8,
    }
}

#[test]
fn only_allocated_unshared_aligned_zeros_are_candidates() {
    let scratch = Sandbox::new().unwrap();
    let path = scratch.path().join("file");
    let mut bytes = vec![0; 32];
    bytes[8..12].fill(1);
    fs::write(&path, &bytes).unwrap();
    let backend = Mapped::new(vec![
        extent(1, 15, false),
        extent(16, 4, true),
        extent(24, 8, false),
    ]);
    let result = plan(&path, &backend, limits(), &|| false).unwrap();
    assert_eq!(
        result.ranges,
        vec![
            Range {
                offset: 4,
                length: 4
            },
            Range {
                offset: 12,
                length: 4
            },
            Range {
                offset: 24,
                length: 8
            }
        ]
    );
    assert_eq!(result.candidate_bytes, 16);
    assert_eq!(result.read_bytes, 20);
    assert!(result.complete);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn limits_cancellation_and_untrusted_maps_fail_closed() {
    let scratch = Sandbox::new().unwrap();
    let path = scratch.path().join("file");
    fs::write(&path, [0; 32]).unwrap();
    let backend = Mapped::new(vec![extent(0, 32, false)]);
    let result = plan(
        &path,
        &backend,
        Limits {
            max_read_bytes: 9,
            ..limits()
        },
        &|| false,
    )
    .unwrap();
    assert!(!result.complete);
    assert_eq!(result.candidate_bytes, 8);
    assert_eq!(
        plan(&path, &backend, limits(), &|| true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    for map in [
        vec![extent(0, 8, false), extent(4, 8, false)],
        vec![extent(0, 33, false)],
        vec![extent(u64::MAX, 2, false)],
    ] {
        assert_eq!(
            plan(&path, &Mapped::new(map), limits(), &|| false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut unavailable = Mapped::new(vec![]);
    unavailable.extents = None;
    assert_eq!(
        plan(&path, &unavailable, limits(), &|| false)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    let mut changed = Mapped::new(vec![extent(0, 32, false)]);
    changed.drift = true;
    assert_eq!(
        plan(&path, &changed, limits(), &|| false)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn range_limit_reports_an_incomplete_plan() {
    let scratch = Sandbox::new().unwrap();
    let path = scratch.path().join("file");
    fs::write(&path, [0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0]).unwrap();
    let backend = Mapped::new(vec![extent(0, 12, false)]);
    let result = plan(
        &path,
        &backend,
        Limits {
            max_ranges: 1,
            ..limits()
        },
        &|| false,
    )
    .unwrap();
    assert!(!result.complete);
    assert_eq!(result.candidate_bytes, 4);
}
