//! Bounded, reusable SQL shapes for batched identity lookups and updates.
use std::sync::OnceLock;

const SHAPES: usize = 10;
const MAX_PAIRS: usize = 512;
static MARK: [OnceLock<String>; SHAPES] = [const { OnceLock::new() }; SHAPES];
static HASH: [OnceLock<String>; SHAPES] = [const { OnceLock::new() }; SHAPES];
static CHUNKS: [OnceLock<String>; SHAPES] = [const { OnceLock::new() }; SHAPES];

/// Returns a bounded chunk lookup shape, with two leading parameters for
/// chunk configuration and maximum payload size.
pub fn chunks_batch(count: usize) -> Option<(&'static str, usize)> {
    if count == 0 || count > 256 {
        return None;
    }
    let capacity = count.next_power_of_two();
    let statement = CHUNKS[capacity.trailing_zeros() as usize].get_or_init(|| {
        let pairs = (0..capacity)
            .map(|pair| format!("(?{}, ?{})", 3 + pair * 2, 4 + pair * 2))
            .collect::<Vec<_>>()
            .join(", ");
        super::statements::FILES_LOAD_CHUNKS_BATCH.replace("(?3, ?4)", &pairs)
    });
    Some((statement, capacity))
}

/// Returns a cached power-of-two statement and its parameter capacity.
/// Unused pairs must be bound to NULL, which cannot match a file identity.
pub fn identity_batch(count: usize, mark_seen: bool) -> Option<(&'static str, usize)> {
    if count == 0 || count > MAX_PAIRS {
        return None;
    }
    let capacity = count.next_power_of_two();
    let slot = capacity.trailing_zeros() as usize;
    let cache = if mark_seen { &MARK } else { &HASH };
    let statement = cache[slot].get_or_init(|| {
        let start = if mark_seen { 2 } else { 1 };
        let placeholders = (0..capacity)
            .map(|pair| format!("(?{}, ?{})", start + pair * 2, start + pair * 2 + 1))
            .collect::<Vec<_>>()
            .join(", ");
        // The registered single-pair SQL is the source for every shape.
        // Only these fixed, internally generated placeholders vary.
        let (source, marker) = if mark_seen {
            (super::statements::TREE_MARK_SEEN, "(?2, ?3)")
        } else {
            (super::statements::FILES_LOAD_HASHES_BATCH, "(?1, ?2)")
        };
        source.replace(marker, &placeholders)
    });
    Some((statement, capacity))
}

#[cfg(test)]
#[path = "batch_tests.rs"]
mod tests;
