//! Read-only Btrfs extent accounting. Tree search requires CAP_SYS_ADMIN.
//! Values describe filesystem data extents, excluding metadata and RAID copies.
use super::{ExtentMap, File, MetadataExt, io};
use std::collections::BTreeMap;
use std::os::fd::AsRawFd;

const TREE_SEARCH: libc::Ioctl = libc::_IOWR::<SearchArgs>(0x94, 17);
const EXTENT_DATA_KEY: u32 = 108;
const BUFFER_SIZE: usize = 3992;

#[repr(C)]
#[derive(Default)]
struct SearchKey {
    tree_id: u64,
    min_objectid: u64,
    max_objectid: u64,
    min_offset: u64,
    max_offset: u64,
    min_transid: u64,
    max_transid: u64,
    min_type: u32,
    max_type: u32,
    nr_items: u32,
    unused: u32,
    reserved: [u64; 4],
}

#[repr(C)]
struct SearchArgs {
    key: SearchKey,
    buffer: [u8; BUFFER_SIZE],
}

// Merge adjacent ranges and reject overlaps or invalid ranges.
fn append_range(ranges: &mut Vec<(u64, u64)>, start: u64, end: u64) -> bool {
    if start >= end {
        return false;
    }
    if let Some(last) = ranges.last_mut() {
        if start < last.1 {
            return false;
        }
        if start == last.1 {
            last.1 = end;
            return true;
        }
    }
    ranges.push((start, end));
    true
}

fn number(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn native_number(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

/// Count each referenced on-disk extent once, even if the file references it
/// more than once. A partial reference retains the entire backing extent.
/// Compare logical coverage with FIEMAP to avoid counting stale tree items.
pub(super) fn backing_extent_bytes(
    file: &File,
    metadata: &std::fs::Metadata,
    map: &ExtentMap,
) -> io::Result<Option<u64>> {
    let mut expected = Vec::new();
    for extent in &map.extents {
        let Some(end) = extent.offset.checked_add(extent.length) else {
            return Ok(None);
        };
        if !append_range(&mut expected, extent.offset, end) {
            return Ok(None);
        }
    }
    let inode = metadata.ino();
    let mut next = 0;
    let mut backing = BTreeMap::new();
    let mut coverage = Vec::new();
    // Bound the ioctl work and memory per file. Large maps remain unknown.
    for _ in 0..128 {
        let mut args = SearchArgs {
            key: SearchKey {
                tree_id: 0,
                min_objectid: inode,
                max_objectid: inode,
                min_offset: next,
                max_offset: u64::MAX,
                max_transid: u64::MAX,
                min_type: EXTENT_DATA_KEY,
                max_type: EXTENT_DATA_KEY,
                nr_items: 1024,
                ..SearchKey::default()
            },
            buffer: [0; BUFFER_SIZE],
        };
        // The fixed-size ABI is 4096 bytes and the kernel fills the buffer.
        if unsafe { libc::ioctl(file.as_raw_fd(), TREE_SEARCH, &mut args) } < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(
                    libc::EPERM | libc::EACCES | libc::ENOTTY | libc::EOPNOTSUPP | libc::EINVAL,
                ) => Ok(None),
                _ => Err(error),
            };
        }
        if args.key.nr_items == 0 {
            return finish(&backing, &coverage, &expected);
        }
        let mut pos = 0usize;
        for _ in 0..args.key.nr_items {
            let Some(object) = native_number(&args.buffer, pos + 8) else {
                return Ok(None);
            };
            let Some(offset) = native_number(&args.buffer, pos + 16) else {
                return Ok(None);
            };
            let Some(header) = args.buffer.get(pos..pos + 32) else {
                return Ok(None);
            };
            let (Ok(kind), Ok(size)) = (
                <[u8; 4]>::try_from(&header[24..28]),
                <[u8; 4]>::try_from(&header[28..32]),
            ) else {
                return Ok(None);
            };
            let size = u32::from_ne_bytes(size) as usize;
            pos += 32;
            let Some(item) = args.buffer.get(pos..pos + size) else {
                return Ok(None);
            };
            pos += size;
            if object != inode || u32::from_ne_bytes(kind) != EXTENT_DATA_KEY || offset < next {
                return Ok(None);
            }
            let Some(following) = offset.checked_add(1) else {
                return Ok(None);
            };
            next = following;
            // Inline data lives in metadata and has no attributable data extent.
            let Some(&kind) = item.get(20) else {
                return Ok(None);
            };
            if !matches!(kind, 1 | 2) || item.len() < 53 {
                return Ok(None);
            }
            let (Some(disk), Some(disk_len), Some(length)) =
                (number(item, 21), number(item, 29), number(item, 45))
            else {
                return Ok(None);
            };
            if disk == 0 && disk_len == 0 {
                continue;
            }
            if disk == 0 || disk_len == 0 || disk.checked_add(disk_len).is_none() {
                return Ok(None);
            }
            if backing
                .insert(disk, disk_len)
                .is_some_and(|old| old != disk_len)
            {
                return Ok(None);
            }
            if kind == 1 && offset < metadata.len() {
                let Some(end) = offset.checked_add(length) else {
                    return Ok(None);
                };
                if !append_range(&mut coverage, offset, end.min(metadata.len())) {
                    return Ok(None);
                }
            }
        }
    }
    Ok(None)
}

fn finish(
    backing: &BTreeMap<u64, u64>,
    coverage: &[(u64, u64)],
    expected: &[(u64, u64)],
) -> io::Result<Option<u64>> {
    if coverage != expected {
        return Ok(None);
    }
    Ok(backing
        .values()
        .try_fold(0u64, |sum, &len| sum.checked_add(len)))
}

#[cfg(test)]
#[path = "btrfs_tests.rs"]
mod tests;
