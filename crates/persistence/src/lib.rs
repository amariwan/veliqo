//! Persistent SQLite storage, indexing and runtime state for Veliqo.

/// Persistent cache implementations and their storage contracts.
pub mod cache;
pub mod diagnostics;
pub mod fingerprints;
pub mod incremental;
pub mod index;
pub mod journal;
pub mod sql;

pub use fingerprints::{FingerprintIndex, FingerprintKey};
pub use incremental::{Change, Reconcile};
pub use index::{
    AccessCachePolicy, AccessCacheStats, AccessSnapshot, ChunkIndex, CompactStats, IndexConfig,
    IndexStats, PerformanceHint, PerformanceRun, PerformanceSnapshot, PlanMember, PlanReadSnapshot,
    PlanScope, PlanSnapshotHeader, PlanState, PruneStats, default_index_path,
};

pub use cache::{
    IncompressibleCache, IncompressibleCache as Incompressible, IncompressibleKey,
    default_cache_path, default_cache_path as default_path,
};
pub use journal::{
    FaultConfig, JournalScan, JsonlJournal, Recovery, RunJournal, RunSummary, default_journal_path,
    history, now_unix_ms, warn_unfinished,
};

pub mod runtime;
