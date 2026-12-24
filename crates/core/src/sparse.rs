//! Read-only discovery of aligned, allocated zero blocks.
//!
//! A candidate is a logical upper bound, not a physical savings estimate.
//! Native allocation, compression and sharing can change the outcome. This
//! module deliberately provides no operation that punches holes.

use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
use veliqo_domain::filesystem::{FileStamp, FilesystemBackend};

const BUFFER_BYTES: usize = 64 * 1024;
const MAX_RANGES: usize = 65_536;

/// Limits for one file inspection.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Alignment required for a candidate range.
    pub alignment: u32,
    /// Maximum bytes read from allocated extents.
    pub max_read_bytes: u64,
    /// Maximum number of retained ranges.
    pub max_ranges: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            alignment: 4096,
            max_read_bytes: 64 * 1024 * 1024,
            max_ranges: 1024,
        }
    }
}

/// A range containing only zeros when inspected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    /// Byte offset in the file.
    pub offset: u64,
    /// Aligned byte length.
    pub length: u64,
}

/// Observations for a read-only plan. No write permission is implied.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Identity, length and timestamps checked before and after the read.
    pub stamp: FileStamp,
    /// Allocation reported by the filesystem, when available.
    pub allocated_bytes: Option<u64>,
    /// Bytes actually read.
    pub read_bytes: u64,
    /// Candidate logical bytes, not a physical space guarantee.
    pub candidate_bytes: u64,
    /// Aligned zero ranges in allocated, unshared extents.
    pub ranges: Vec<Range>,
    /// False if a read or range limit stopped inspection early.
    pub complete: bool,
}

/// Inspect one regular file without changing it. Unknown extent layouts and
/// unstable identities are rejected; shared extents and holes are skipped.
pub fn plan(
    path: &Path,
    backend: &impl FilesystemBackend,
    limits: Limits,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Plan> {
    let alignment = u64::from(limits.alignment);
    if !alignment.is_power_of_two()
        || alignment > BUFFER_BYTES as u64
        || limits.max_read_bytes < alignment
        || !(1..=MAX_RANGES).contains(&limits.max_ranges)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sparse plan limits",
        ));
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if backend.is_link(&metadata) || !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let expected = backend.stamp_path_with_metadata(path, &metadata)?;
    if expected.id.is_none() || (expected.modified.is_none() && expected.change.is_none()) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file identity or timestamps unavailable",
        ));
    }
    let (mut file, opened) = backend.open_read_stamped(path)?;
    if opened != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed while opening",
        ));
    }
    let extents = backend
        .storage_extents(&file)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "extent layout unavailable"))?;
    let allocated_bytes = backend.storage_usage(&file)?.allocated_bytes;
    // Validate the entire map before reading; overlapping or out-of-bounds
    // mappings cannot establish that a range is allocated and unshared.
    let mut previous_end = 0;
    for extent in &extents {
        let end = extent
            .offset
            .checked_add(extent.length)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "extent overflow"))?;
        if extent.length == 0 || extent.offset < previous_end || end > expected.length {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid extent map",
            ));
        }
        previous_end = end;
    }
    let mut result = Plan {
        stamp: expected.clone(),
        allocated_bytes,
        read_bytes: 0,
        candidate_bytes: 0,
        ranges: Vec::new(),
        complete: true,
    };
    let mut buffer = vec![0; BUFFER_BYTES];
    'extents: for extent in extents.iter().filter(|e| !e.shared) {
        let end = extent.offset + extent.length;
        let Some(mut offset) = extent
            .offset
            .checked_add(alignment - 1)
            .map(|n| n / alignment * alignment)
        else {
            continue;
        };
        let end = end / alignment * alignment;
        if offset >= end {
            continue;
        }
        file.seek(SeekFrom::Start(offset))?;
        while offset < end {
            if cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let remaining = (limits.max_read_bytes - result.read_bytes) / alignment * alignment;
            if remaining == 0 {
                result.complete = false;
                break 'extents;
            }
            let count = (end - offset).min(remaining).min(BUFFER_BYTES as u64) as usize;
            file.read_exact(&mut buffer[..count])?;
            result.read_bytes += count as u64;
            for block in buffer[..count].chunks_exact(alignment as usize) {
                if block.iter().all(|byte| *byte == 0) {
                    if let Some(last) = result
                        .ranges
                        .last_mut()
                        .filter(|r| r.offset + r.length == offset)
                    {
                        last.length += alignment;
                    } else if result.ranges.len() < limits.max_ranges {
                        result.ranges.push(Range {
                            offset,
                            length: alignment,
                        });
                    } else {
                        result.complete = false;
                        break 'extents;
                    }
                    result.candidate_bytes += alignment;
                }
                offset += alignment;
            }
        }
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if backend.is_link(&metadata)
        || !metadata.is_file()
        || backend.stamp_path_with_metadata(path, &metadata)? != expected
        || backend.stamp_file(&file)? != expected
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file changed during inspection",
        ));
    }
    Ok(result)
}

#[cfg(test)]
#[path = "sparse_tests.rs"]
mod tests;
