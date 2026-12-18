//! Path containment used before filesystem mutation.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Resolves `candidate` below `root`, rejecting absolute paths and any `..`
/// that would climb above the root.
pub fn normalize_within(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let mut parts: Vec<OsString> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(root.join(parts.iter().collect::<PathBuf>()))
}

#[cfg(test)]
#[path = "path_tests.rs"]
mod tests;
