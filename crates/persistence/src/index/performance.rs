//! Bounded, scoped observations of completed optimization runs.
//! These are scheduling hints, never evidence that a file is safe to mutate.
use super::{ChunkIndex, access::data_version, db_error, path_bytes, path_from_bytes};
use crate::sql::{METRICS, SqlConnectionExt, index::QueryId};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use veliqo_domain::{access::PredictionSummary, filesystem::Capabilities, report::RunReport};

mod codec;

pub(super) const LEGACY_TABLES: &str =
    include_str!("../../sql/index/migrations/004_performance.sql");

pub(super) const TABLES: &str = include_str!("../../sql/index/schema/performance.sql");

/// Migrate legacy JSON without allocating unbounded values in Rust. Invalid
/// oversized records are disposable hints and are omitted. The caller wraps
/// this entire operation in a transaction.
pub(super) const MIGRATE: &str =
    include_str!("../../sql/index/migrations/006_prepare_performance.sql");

pub(super) const COPY_LEGACY: &str =
    include_str!("../../sql/index/migrations/006_copy_performance.sql");

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// Measurements associated with a performance run.
pub struct PerformanceRun {
    /// Observed unix, in seconds.
    pub observed_unix_seconds: i64,
    /// Filesystem capabilities observed during the run.
    pub capabilities: Capabilities,
    /// Architecture of the system that produced the observation.
    pub architecture: String,
    /// Summary of access predictions from the run.
    pub predictions: PredictionSummary,
    /// Sum of logical file lengths, in bytes.
    pub logical_bytes: u64,
    /// Elapsed, in milliseconds.
    pub elapsed_ms: u64,
    /// Estimated freed, in bytes.
    pub estimated_freed_bytes: u64,
    /// Number of files processed by whole-file cloning.
    pub cloned_files: u64,
    /// Number of files with ranges accepted by the kernel.
    pub range_shared_files: u64,
    /// Number of files compressed.
    pub compressed_files: u64,
    /// Allocation before compression, in bytes.
    pub compressed_before_bytes: u64,
    /// Allocation after compression, in bytes.
    pub compressed_after_bytes: u64,
    /// Number of files rejected as incompressible.
    pub incompressible_files: u64,
    /// Number of files materialized from compressed storage.
    pub deoptimized_files: u64,
}

impl PerformanceRun {
    /// Encode a bounded, versioned record with a corruption checksum.
    pub fn to_binary(&self) -> io::Result<Vec<u8>> {
        Ok(codec::encode(self)?.as_slice().to_vec())
    }

    /// Decode an untrusted binary record after checking its size and checksum.
    pub fn from_binary(bytes: &[u8]) -> io::Result<Self> {
        codec::decode(bytes)
    }

    /// Only actual completed runs can supply measured outcomes.
    pub fn from_report(
        report: &RunReport,
        capabilities: Capabilities,
        predictions: PredictionSummary,
    ) -> io::Result<Self> {
        if report.dry_run || report.interrupted {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "run did not complete",
            ));
        }
        let observed_unix_seconds = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs()
            .try_into()
            .map_err(io::Error::other)?;
        Ok(Self {
            observed_unix_seconds,
            capabilities,
            architecture: std::env::consts::ARCH.to_owned(),
            predictions,
            logical_bytes: report.scan.logical_bytes,
            elapsed_ms: report.duration.total_ms.min(u128::from(u64::MAX)) as u64,
            estimated_freed_bytes: report.space.freed_estimated_bytes,
            cloned_files: report.actions.cloned_files,
            range_shared_files: report.actions.range_shared_files,
            compressed_files: report.actions.compressed_files,
            compressed_before_bytes: report.actions.compressed_before_bytes,
            compressed_after_bytes: report.actions.compressed_after_bytes,
            incompressible_files: report.actions.incompressible_files,
            deoptimized_files: report.actions.deoptimized_files,
        })
    }
}

type StoredRun = (i64, i64, Option<i64>, Option<i64>, Vec<u8>);

fn decode_run((format, observed, elapsed, freed, data): StoredRun) -> io::Result<PerformanceRun> {
    let run: PerformanceRun = match format {
        0 => {
            let run: PerformanceRun = serde_json::from_slice(&data)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            codec::encode(&run)?;
            run
        }
        1 if data.len() <= codec::MAX_BYTES => codec::decode(&data)?,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid performance format",
            ));
        }
    };
    if run.observed_unix_seconds != observed
        || (format == 1
            && (elapsed != Some(run.elapsed_ms as i64)
                || freed != Some(run.estimated_freed_bytes as i64)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "performance metadata mismatch",
        ));
    }
    Ok(run)
}

/// A scheduling hint bound to the volume identity stored with the run.
#[derive(Debug, Clone)]
pub struct PerformanceHint {
    /// Volume identifier used to scope the scheduling hint.
    pub volume: u64,
    /// Stored identity associated with the performance hint.
    pub identity: String,
    /// Run that produced the hint.
    pub run: PerformanceRun,
}

const MAX_SNAPSHOT_ROOTS: usize = 4096;
const MAX_SNAPSHOT_PATH_BYTES: usize = 4 * 1024 * 1024;

/// A bounded immutable view of the latest run per root. Paths passed to
/// `candidates` must already be canonical. Check freshness between batches.
#[derive(Clone)]
pub struct PerformanceSnapshot {
    roots: Arc<HashMap<PathBuf, Vec<PerformanceHint>>>,
    owner: Arc<()>,
    data_version: i64,
    local_changes: u64,
}

impl PerformanceSnapshot {
    /// Return the snapshot hints for the supplied canonical root.
    pub fn candidates(&self, canonical_root: &Path) -> &[PerformanceHint] {
        self.roots.get(canonical_root).map_or(&[], Vec::as_slice)
    }

    /// Check whether the observation is still current.
    pub fn is_current(&self, index: &ChunkIndex) -> io::Result<bool> {
        if !Arc::ptr_eq(&self.owner, &index.snapshot_owner) {
            return Ok(false);
        }
        let connection = index.lock();
        Ok(connection.total_changes() == self.local_changes
            && data_version(&connection)? == self.data_version)
    }
}

impl ChunkIndex {
    /// Return None when the complete view exceeds the memory budget. Callers
    /// can then use indexed point lookups. A concurrent commit causes a retry.
    pub fn performance_snapshot(&self) -> io::Result<Option<PerformanceSnapshot>> {
        let mut connection = self.lock();
        for _ in 0..3 {
            let version = data_version(&connection)?;
            let changes = connection.total_changes();
            let transaction = connection.transaction().map_err(db_error)?;
            let mut roots: HashMap<PathBuf, Vec<PerformanceHint>> = HashMap::new();
            let mut count = 0;
            let mut path_bytes = 0_usize;
            {
                let mut statement = transaction
                    .prepare_cached(crate::sql::statements::PERFORMANCE_PERFORMANCE_SNAPSHOT_SELECT)
                    .map_err(db_error)?;
                let within_limits = METRICS.timed(
                    QueryId::PerformancePerformanceSnapshotSelect,
                    || -> io::Result<bool> {
                        let mut rows = statement.query([]).map_err(db_error)?;
                        while let Some(row) = rows.next().map_err(db_error)? {
                            count += 1;
                            let root: Vec<u8> = row.get(0).map_err(db_error)?;
                            path_bytes = path_bytes.saturating_add(root.len());
                            if count > MAX_SNAPSHOT_ROOTS || path_bytes > MAX_SNAPSHOT_PATH_BYTES {
                                return Ok(false);
                            }
                            let identity: Vec<u8> = row.get(2).map_err(db_error)?;
                            let identity = String::from_utf8(identity)
                                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                            let run = decode_run((
                                row.get(3).map_err(db_error)?,
                                row.get(4).map_err(db_error)?,
                                row.get(5).map_err(db_error)?,
                                row.get(6).map_err(db_error)?,
                                row.get(7).map_err(db_error)?,
                            ))?;
                            roots.entry(path_from_bytes(&root)).or_default().push(
                                PerformanceHint {
                                    volume: row.get::<_, i64>(1).map_err(db_error)? as u64,
                                    identity,
                                    run,
                                },
                            );
                        }
                        Ok(true)
                    },
                )?;
                if !within_limits {
                    return Ok(None);
                }
            }
            transaction.commit().map_err(db_error)?;
            if data_version(&connection)? == version && connection.total_changes() == changes {
                return Ok(Some(PerformanceSnapshot {
                    roots: Arc::new(roots),
                    owner: Arc::clone(&self.snapshot_owner),
                    data_version: version,
                    local_changes: changes,
                }));
            }
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "index changed while building performance snapshot",
        ))
    }
    /// Retain the last 16 runs for each canonical root and at most 16384
    /// overall. The caller must revalidate the volume identity after the run.
    pub fn record_performance(
        &self,
        volume: u64,
        identity: &str,
        root: &Path,
        run: &PerformanceRun,
    ) -> io::Result<()> {
        let root = path_bytes(&std::fs::canonicalize(root)?);
        if root.len() > 32768 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "performance root too large",
            ));
        }
        let payload = codec::encode(run)?;
        let mut connection = self.lock();
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let matches: bool = tx
            .query_registered(
                crate::sql::index::QueryId::AccessRecordAccessesInnerSelect,
                params![volume as i64, identity.as_bytes()],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !matches {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "volume identity changed",
            ));
        }
        tx.execute_registered(
            crate::sql::index::QueryId::PerformanceRecordPerformanceInsert,
            params![
                volume as i64,
                root,
                run.observed_unix_seconds,
                run.elapsed_ms as i64,
                run.estimated_freed_bytes as i64,
                payload.as_slice()
            ],
        )
        .map_err(db_error)?;
        let id = tx.last_insert_rowid();
        tx.execute_registered(
            crate::sql::index::QueryId::PerformanceRecordPerformanceDelete,
            params![volume as i64, root],
        )
        .map_err(db_error)?;
        // Global pruning is amortized over 64 inserts. AUTOINCREMENT keeps
        // the range bounded to at most 16384 + 63 rows even after deletions.
        if id > 16384 && id % 64 == 0 {
            tx.execute_registered(
                crate::sql::index::QueryId::PerformanceRecordPerformanceDelete2,
                [id - 16384],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)
    }

    /// Load the newest result for this exact root and verified volume.
    pub fn latest_performance(
        &self,
        volume: u64,
        identity: &str,
        root: &Path,
    ) -> io::Result<Option<PerformanceRun>> {
        let root = path_bytes(&std::fs::canonicalize(root)?);
        let connection = self.lock();
        let payload: Option<StoredRun> = connection
            .query_registered(
                crate::sql::index::QueryId::PerformanceLatestPerformanceSelect,
                params![volume as i64, root, identity.as_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(db_error)?;
        payload.map(decode_run).transpose()
    }
}

#[cfg(test)]
#[path = "performance_tests.rs"]
mod tests;
