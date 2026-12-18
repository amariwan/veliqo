//! Bounded, explicitly observed file activity. These samples do not imply
//! continuous coverage and cannot establish that a file is cold.

use crate::fingerprint::FileFingerprint;

/// Duration of the access profiling window in seconds.
pub const PROFILE_WINDOW_SECONDS: i64 = 30 * 24 * 60 * 60;

/// Counts describe predictions made for a scan, not observed accesses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PredictionSummary {
    /// Number of files classified as hot.
    pub hot: u64,
    /// Number of files classified as warm.
    pub warm: u64,
    /// Number of files classified as cold or archival.
    pub cold: u64,
    /// Number of files classified as write intensive.
    pub write_intensive: u64,
    /// Number of files without a known classification.
    pub unknown: u64,
    /// Sum of confidence scores on a 0 to 100 scale.
    pub confidence_sum: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Kind of file access recorded by the access engine.
pub enum AccessKind {
    /// A read without a more specific access pattern.
    Read,
    /// A read following sequential offsets.
    SequentialRead,
    /// A read at nonsequential offsets.
    RandomRead,
    /// A write to the file.
    Write,
}

/// Report successful I/O only. The fingerprint must describe the file at
/// observation time. Writes may carry recent write counts across revisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessObservation {
    /// Identity and change evidence for the observed file.
    pub file: FileFingerprint,
    /// Observation time in seconds since the Unix epoch.
    pub at_unix_seconds: i64,
    /// Type of successful access observed.
    pub kind: AccessKind,
    /// Number of bytes read or written by this observation.
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Access history summarized for a file.
pub struct AccessProfile {
    /// Identity and change evidence for the profiled file.
    pub file: FileFingerprint,
    /// Time when the file was first observed.
    pub first_seen: i64,
    /// Time when the file was last observed.
    pub last_seen: i64,
    /// Time of the most recent observed read, if known.
    pub last_read: Option<i64>,
    /// Time of the most recent observed write, if known.
    pub last_write: Option<i64>,
    /// Number of observed reads.
    pub reads: u32,
    /// Number of observed writes.
    pub writes: u32,
    /// Number of reads classified as sequential.
    pub sequential_reads: u32,
    /// Number of reads classified as random.
    pub random_reads: u32,
    /// Read, in bytes.
    pub read_bytes: u64,
    /// Write, in bytes.
    pub write_bytes: u64,
}

impl AccessProfile {
    /// Incorporate an ordered sample. Reject invalid or stale observations;
    /// start a new bounded window when the previous one expires or changes.
    pub fn observe(previous: Option<Self>, event: AccessObservation) -> Option<Self> {
        let valid_time = |time: Option<(i64, i64)>| {
            time.is_some_and(|(_, nanos)| (0..1_000_000_000).contains(&nanos))
        };
        if event.at_unix_seconds < 0
            || event.bytes == 0
            || event.file.length > i64::MAX as u64
            || !valid_time(event.file.modified)
            || !valid_time(event.file.change)
            || previous.is_some_and(|p| event.at_unix_seconds < p.last_seen)
        {
            return None;
        }
        // A successful write normally changes the fingerprint. Retain only
        // recent write activity for the same identity; old reads must never
        // describe the new contents. Reused identities can only make this
        // protection more conservative.
        let prior_writes = previous.filter(|p| {
            event.kind == AccessKind::Write
                && p.file.id == event.file.id
                && p.last_write
                    .is_some_and(|last| event.at_unix_seconds.saturating_sub(last) < 86400)
                && event.at_unix_seconds.saturating_sub(p.first_seen) < PROFILE_WINDOW_SECONDS
        });
        let mut profile = previous
            .filter(|p| {
                p.file == event.file
                    && event.at_unix_seconds.saturating_sub(p.first_seen) < PROFILE_WINDOW_SECONDS
            })
            .unwrap_or(Self {
                file: event.file,
                first_seen: event.at_unix_seconds,
                last_seen: event.at_unix_seconds,
                last_read: None,
                last_write: None,
                reads: 0,
                writes: 0,
                sequential_reads: 0,
                random_reads: 0,
                read_bytes: 0,
                write_bytes: 0,
            });
        if profile.writes == 0
            && let Some(previous) = prior_writes
        {
            profile.first_seen = previous.first_seen;
            profile.writes = previous.writes;
            profile.write_bytes = previous.write_bytes;
            profile.last_write = previous.last_write;
        }
        profile.last_seen = event.at_unix_seconds;
        // SQLite integers are signed; keep persisted byte counters representable.
        let add_bytes = |value: u64| value.saturating_add(event.bytes).min(i64::MAX as u64);
        match event.kind {
            AccessKind::Write => {
                profile.writes = profile.writes.saturating_add(1);
                profile.write_bytes = add_bytes(profile.write_bytes);
                profile.last_write = Some(event.at_unix_seconds);
            }
            kind => {
                let count_category = profile.reads < u32::MAX;
                profile.reads = profile.reads.saturating_add(1);
                profile.read_bytes = add_bytes(profile.read_bytes);
                profile.last_read = Some(event.at_unix_seconds);
                match (kind, count_category) {
                    (AccessKind::SequentialRead, true) => {
                        profile.sequential_reads = profile.sequential_reads.saturating_add(1);
                    }
                    (AccessKind::RandomRead, true) => {
                        profile.random_reads = profile.random_reads.saturating_add(1);
                    }
                    _ => {}
                }
            }
        }
        Some(profile)
    }

    /// Check the internal consistency of the recorded values.
    pub fn is_consistent(&self) -> bool {
        let in_window = |time: i64| time >= self.first_seen && time <= self.last_seen;
        let valid_stamp = |time: Option<(i64, i64)>| {
            time.is_some_and(|(_, nanos)| (0..1_000_000_000).contains(&nanos))
        };
        self.first_seen >= 0
            && self.file.length <= i64::MAX as u64
            && valid_stamp(self.file.modified)
            && valid_stamp(self.file.change)
            && self.last_seen >= self.first_seen
            && self.last_seen - self.first_seen < PROFILE_WINDOW_SECONDS
            && self.last_read.is_some() == (self.reads > 0)
            && self.last_write.is_some() == (self.writes > 0)
            && self.last_read.is_none_or(in_window)
            && self.last_write.is_none_or(in_window)
            && u64::from(self.sequential_reads) + u64::from(self.random_reads)
                <= u64::from(self.reads)
            && (self.reads > 0) == (self.read_bytes > 0)
            && (self.writes > 0) == (self.write_bytes > 0)
            && self.read_bytes <= i64::MAX as u64
            && self.write_bytes <= i64::MAX as u64
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
