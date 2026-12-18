//! Descriptor identity checks used before replacement.

/// Two handles name the same file only when device and inode both match.
pub fn same_file(dev_a: u64, ino_a: u64, dev_b: u64, ino_b: u64) -> bool {
    dev_a == dev_b && ino_a == ino_b
}

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;
