//! Reconciliation of native change notifications with the durable tree.
//!
//! A watcher reports changes; this module folds them into the index so the next
//! scan only revisits affected paths. When the history is incomplete the tree is
//! discarded and the caller falls back to a full walk. Nothing here authorizes
//! a mutation: the scan still revalidates every file it plans against.

use crate::index::ChunkIndex;
use std::io;
use std::path::{Path, PathBuf};

/// One observed change since the last completed scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A path whose content or metadata may have changed.
    Modified(PathBuf),
    /// A path removed from the tree.
    Removed(PathBuf),
    /// A path moved; both endpoints are re-examined.
    Renamed {
        #[doc = "Original path before the rename."]
        from: PathBuf,
        #[doc = "Destination path after the rename."]
        to: PathBuf,
    },
    /// The change history is incomplete (queue overflow, journal loss).
    Overflow,
    /// A volume was unmounted, remounted or replaced.
    Remounted(PathBuf),
}

impl Change {
    /// Whether this change makes all recorded history unreliable.
    fn is_fatal(&self) -> bool {
        matches!(self, Change::Overflow | Change::Remounted(_))
    }
}

/// Outcome of applying a change batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reconcile {
    /// The caller must walk every root: no hint survived this batch.
    pub full_rescan: bool,
    /// Tree rows invalidated.
    pub forgotten: u64,
    /// Changes applied.
    pub changes: usize,
}

impl ChunkIndex {
    /// Applies a complete change batch to the persisted tree.
    ///
    /// The caller must pass every change since the last completed scan,
    /// including an [`Change::Overflow`] marker when events were lost. After a
    /// non-fatal batch the tree is trusted for the next scan; after a fatal one
    /// it is emptied and the trust flag stays down until a full scan finishes.
    pub fn reconcile(&self, changes: &[Change]) -> io::Result<Reconcile> {
        let mut outcome = Reconcile {
            changes: changes.len(),
            ..Reconcile::default()
        };
        if self.tree_history_lost() || changes.iter().any(Change::is_fatal) {
            outcome.full_rescan = true;
            outcome.forgotten = self.discard_tree()?;
            return Ok(outcome);
        }
        let mut paths = Vec::with_capacity(changes.len());
        for change in changes {
            match change {
                Change::Overflow => unreachable!("handled above"),
                Change::Modified(path) | Change::Removed(path) | Change::Remounted(path) => {
                    paths.push(path.clone());
                }
                Change::Renamed { from, to } => {
                    paths.push(from.clone());
                    paths.push(to.clone());
                }
            }
        }
        outcome.forgotten = match self.invalidate_paths(&paths) {
            Ok(count) => count,
            Err(error) => {
                self.mark_tree_history_lost();
                return Err(error);
            }
        };
        if !self.trust_reconciled_tree() {
            outcome.full_rescan = true;
            outcome.forgotten = outcome.forgotten.saturating_add(self.discard_tree()?);
        }
        Ok(outcome)
    }

    /// Empties the persisted tree without touching cached fingerprints.
    pub fn discard_tree(&self) -> io::Result<u64> {
        self.mark_tree_history_lost();
        let removed = self.remove_all_tree_rows()?;
        Ok(removed)
    }
}

/// Normalizes a changed path before it is used as a tree key.
///
/// The scan records canonical roots, so a watcher path is only useful when it
/// already lies below one. Paths outside every root are dropped by the caller.
pub fn within_root(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .find(|root| path.starts_with(root))
        .map(|_| path.to_path_buf())
}

#[cfg(test)]
#[path = "incremental_tests.rs"]
mod tests;
