//! Collect a run only when its scope and volume can be identified reliably.
use crate::NativeBackend;
use std::{io, path::PathBuf};
use veliqo_domain::{
    access::PredictionSummary,
    filesystem::{Capabilities, FileId, FilesystemBackend},
    report::RunReport,
};
use veliqo_persistence::{ChunkIndex, PerformanceRun};

/// Scope of a recorded optimization run.
pub struct RunScope {
    root: PathBuf,
    root_id: FileId,
    identity: String,
    capabilities: Capabilities,
}

impl RunScope {
    /// Multi-root or multi-volume runs cannot be attributed to one root.
    pub fn capture(
        index: &ChunkIndex,
        roots: &[PathBuf],
        files: impl Iterator<Item = Option<FileId>>,
    ) -> io::Result<Option<Self>> {
        let [root] = roots else { return Ok(None) };
        let root = std::fs::canonicalize(root)?;
        let Some(root_id) = NativeBackend.stamp_path(&root)?.id else {
            return Ok(None);
        };
        if files
            .into_iter()
            .any(|id| id.is_none_or(|id| id.volume != root_id.volume))
        {
            return Ok(None);
        }
        let identity = NativeBackend.volume_id(&root)?;
        let capabilities = NativeBackend.capabilities(&root)?;
        index.observe_volume(root_id.volume, &identity, &root)?;
        Ok(Some(Self {
            root,
            root_id,
            identity,
            capabilities,
        }))
    }

    /// Recheck the root and volume before attributing the result.
    pub fn save(
        &self,
        index: &ChunkIndex,
        report: &RunReport,
        predictions: PredictionSummary,
    ) -> io::Result<()> {
        if report.dry_run || report.interrupted {
            return Ok(());
        }
        if NativeBackend.stamp_path(&self.root)?.id != Some(self.root_id)
            || NativeBackend.volume_id(&self.root)? != self.identity
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "run root changed",
            ));
        }
        let run = PerformanceRun::from_report(report, self.capabilities.clone(), predictions)?;
        index.record_performance(self.root_id.volume, &self.identity, &self.root, &run)
    }
}
