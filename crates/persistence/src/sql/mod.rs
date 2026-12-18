//! Central SQL registry.
//!
//! Every statement this crate owns is declared once here, embedded from
//! `crates/persistence/sql` at compile time. The registry is the single source
//! of truth for query text, stable identifiers, and the schema snapshot used by
//! documentation and validation. Dynamic statements whose shape depends on a
//! batch size stay in code and are documented at their call site.
//!
//! Query ids are array indices: looking one up is a bounds-checked load, not a
//! hash or search.

pub mod batch;
#[doc(hidden)]
pub mod benchmark;
pub mod index;
pub mod migrations;
#[cfg(test)]
mod result_columns;
pub mod runtime;
pub mod statements;
pub mod typed;

/// One registered statement.
#[derive(Clone, Copy, Debug)]
pub struct QueryDef {
    /// Stable identifier of the registered SQL statement.
    pub id: index::QueryId,
    /// Stable identifier, `subsystem.group.action`.
    pub name: &'static str,
    /// Subsystem that owns the SQL statement.
    pub subsystem: &'static str,
    /// Human readable purpose of the statement.
    pub description: &'static str,
    /// SQL text registered for the query.
    pub sql: &'static str,
    /// Bind parameters the statement expects.
    pub params: usize,
    /// Whether the statement returns rows.
    pub rows: bool,
}

/// Every registered statement, in id order.
pub const REGISTRY: &[QueryDef] = index::REGISTRY;

impl index::QueryId {
    /// The registry entry for this id.
    pub fn def(self) -> &'static QueryDef {
        &REGISTRY[self as usize]
    }

    /// The statement text.
    pub fn sql(self) -> &'static str {
        self.def().sql
    }

    /// The stable identifier.
    pub fn name(self) -> &'static str {
        self.def().name
    }
}

/// Executions and total time of one registered statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryStat {
    /// Stable name of the registered SQL statement.
    pub name: &'static str,
    /// Number of recorded executions.
    pub executions: u64,
    /// Accumulated execution time in nanoseconds.
    pub total_nanos: u64,
    /// Logarithmic latency buckets in microseconds, with the last bucket open-ended.
    pub latency_buckets: [u64; LATENCY_BUCKETS],
}

/// Number of buckets in the latency histogram.
pub const LATENCY_BUCKETS: usize = 20;

impl QueryStat {
    /// An upper bound for the requested percentile, or None for an empty sample
    /// or a percentile falling in the open-ended bucket.
    pub fn percentile_upper_micros(&self, percentile: u32) -> Option<u64> {
        if self.executions == 0 || !(1..=100).contains(&percentile) {
            return None;
        }
        let target = self
            .executions
            .saturating_mul(u64::from(percentile))
            .div_ceil(100);
        let mut count = 0u64;
        for (index, bucket) in self.latency_buckets.iter().enumerate() {
            count = count.saturating_add(*bucket);
            if count >= target {
                return (index + 1 < LATENCY_BUCKETS).then_some(1u64 << index);
            }
        }
        None
    }
}

/// Optional per-statement counters.
///
/// Disabled by default: `record` then costs one relaxed atomic load. Enabled
/// counters use one relaxed add each, so diagnostics never serialize callers.
pub struct QueryMetrics {
    enabled: std::sync::atomic::AtomicBool,
    counts: [std::sync::atomic::AtomicU64; index::QueryId::COUNT],
    nanos: [std::sync::atomic::AtomicU64; index::QueryId::COUNT],
    buckets: [[std::sync::atomic::AtomicU64; LATENCY_BUCKETS]; index::QueryId::COUNT],
}

impl QueryMetrics {
    /// Construct a `QueryMetrics` from the supplied value.
    pub const fn new() -> Self {
        Self {
            enabled: std::sync::atomic::AtomicBool::new(false),
            counts: [const { std::sync::atomic::AtomicU64::new(0) }; index::QueryId::COUNT],
            nanos: [const { std::sync::atomic::AtomicU64::new(0) }; index::QueryId::COUNT],
            buckets: [const { [const { std::sync::atomic::AtomicU64::new(0) }; LATENCY_BUCKETS] };
                index::QueryId::COUNT],
        }
    }

    /// Enable or disable process local query timing.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Return whether query timing is enabled.
    pub fn enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Counts one execution and adds its duration.
    pub fn record(&self, id: index::QueryId, elapsed: std::time::Duration) {
        if !self.enabled() {
            return;
        }
        use std::sync::atomic::Ordering;
        self.counts[id as usize].fetch_add(1, Ordering::Relaxed);
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.nanos[id as usize].fetch_add(nanos, Ordering::Relaxed);
        let micros = nanos / 1_000;
        let bucket = (u64::BITS - micros.leading_zeros()) as usize;
        self.buckets[id as usize][bucket.min(LATENCY_BUCKETS - 1)].fetch_add(1, Ordering::Relaxed);
    }

    /// Runs `work`, recording its duration only while enabled.
    pub fn timed<T>(&self, id: index::QueryId, work: impl FnOnce() -> T) -> T {
        if !self.enabled() {
            return work();
        }
        let start = std::time::Instant::now();
        let value = work();
        self.record(id, start.elapsed());
        value
    }

    /// Counters observed so far, in id order, including zeros.
    pub fn snapshot(&self) -> Vec<QueryStat> {
        use std::sync::atomic::Ordering;
        index::QueryId::ALL
            .iter()
            .map(|&id| QueryStat {
                name: id.name(),
                executions: self.counts[id as usize].load(Ordering::Relaxed),
                total_nanos: self.nanos[id as usize].load(Ordering::Relaxed),
                latency_buckets: std::array::from_fn(|bucket| {
                    self.buckets[id as usize][bucket].load(Ordering::Relaxed)
                }),
            })
            .collect()
    }

    /// Clear the accumulated query metrics.
    pub fn reset(&self) {
        use std::sync::atomic::Ordering;
        for id in index::QueryId::ALL {
            self.counts[*id as usize].store(0, Ordering::Relaxed);
            self.nanos[*id as usize].store(0, Ordering::Relaxed);
            for bucket in &self.buckets[*id as usize] {
                bucket.store(0, Ordering::Relaxed);
            }
        }
    }
}

impl Default for QueryMetrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide counters. Embedders enable them explicitly.
pub static METRICS: QueryMetrics = QueryMetrics::new();

/// Reuse SQLite's per-connection statement cache for registered operations.
/// Timing is optional and includes preparation on a cache miss.
pub trait SqlConnectionExt {
    /// Execute a registered SQL statement with the supplied parameters.
    fn execute_registered<P: rusqlite::Params>(
        &self,
        id: index::QueryId,
        params: P,
    ) -> rusqlite::Result<usize>;
    /// Query a registered SQL statement and decode rows with the supplied function.
    fn query_registered<P: rusqlite::Params, T, F>(
        &self,
        id: index::QueryId,
        params: P,
        map: F,
    ) -> rusqlite::Result<T>
    where
        F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>;
}

impl SqlConnectionExt for rusqlite::Connection {
    fn execute_registered<P: rusqlite::Params>(
        &self,
        id: index::QueryId,
        params: P,
    ) -> rusqlite::Result<usize> {
        METRICS.timed(id, || self.prepare_cached(id.sql())?.execute(params))
    }

    fn query_registered<P: rusqlite::Params, T, F>(
        &self,
        id: index::QueryId,
        params: P,
        map: F,
    ) -> rusqlite::Result<T>
    where
        F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        METRICS.timed(id, || self.prepare_cached(id.sql())?.query_row(params, map))
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
