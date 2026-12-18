use super::*;
use veliqo_domain::fingerprint::FileFingerprint;

fn profile(file: u128) -> AccessProfile {
    AccessProfile {
        file: FileFingerprint {
            id: FileId { volume: 1, file },
            length: 1,
            modified: Some((1, 0)),
            change: Some((1, 0)),
        },
        first_seen: 1,
        last_seen: 1,
        last_read: Some(1),
        last_write: None,
        reads: 1,
        writes: 0,
        sequential_reads: 0,
        random_reads: 0,
        read_bytes: 1,
        write_bytes: 0,
    }
}

#[test]
fn doorkeeper_keeps_unique_scan_keys_out_of_frequency_rows() {
    // SplitMix64 produces a reproducible stream of well-distributed hashes.
    fn mix(mut value: u64) -> u64 {
        value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    let mut sketch = Sketch::default();
    for id in 0..48_000 {
        sketch.observe(mix(id));
    }
    let false_positives = (48_000..52_096)
        .filter(|&id| sketch.door_contains(mix(id)))
        .count();
    assert!(false_positives < 100, "{false_positives} false positives");

    let reused = mix(52_096);
    sketch.observe(reused);
    let first = sketch.estimate(reused);
    sketch.observe(reused);
    assert!(sketch.estimate(reused) > first);
}

#[test]
fn tiny_lfu_preserves_reused_keys_during_a_unique_scan() {
    let mut cache = ProfileCache::new(AccessCachePolicy::TinyLfu);
    for file in 0..64 {
        let item = profile(file);
        for _ in 0..2 {
            cache.get(item.file.id);
            cache.insert(item);
        }
    }
    let initial = cache.stats();
    for file in 64..200_064 {
        let item = profile(file);
        if cache.get(item.file.id).is_none() {
            cache.insert(item);
        }
        if file % 16 == 0 {
            // Rotate through all 64 hot keys. Using `file % 64` here
            // repeatedly visits only four keys because `file` is a
            // multiple of 16, leaving the other 60 cold.
            let hot = profile((file / 16) % 64);
            if cache.get(hot.file.id).is_none() {
                cache.insert(hot);
            }
        }
    }
    let after = cache.stats();
    assert!(after.admissions - initial.admissions < 10_000);
    assert!(after.entries <= CAPACITY);
    for file in 0..64 {
        assert!(cache.get(profile(file).file.id).is_some());
    }
}
