//! Deterministic workload classification from filesystem metadata.
//!
//! Access timestamps can indicate activity but cannot prove inactivity.
//! Cold classification requires a complete read history covering 30 days.

use std::time::{Duration, SystemTime};
use veliqo_domain::filesystem::{FileId, FileStamp};
use veliqo_domain::optimization::ReadHistory;

/// How often a file appears to be used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WorkloadClass {
    /// Recently accessed or modified, or latency-sensitive.
    Hot,
    /// Some activity or change within the observation window.
    Warm,
    /// Complete read history and metadata show no activity for 30 days.
    Cold,
    /// Not enough trustworthy evidence.
    #[default]
    Unknown,
}

impl WorkloadClass {
    /// Return the stable textual representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "hot",
            Self::Warm => "warm",
            Self::Cold => "cold",
            Self::Unknown => "unknown",
        }
    }

    /// Parses the name used in policy documents.
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "hot" => Some(Self::Hot),
            "warm" => Some(Self::Warm),
            "cold" => Some(Self::Cold),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

impl std::fmt::Display for WorkloadClass {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The timestamps and clock used to classify one file.
#[derive(Debug, Clone, Copy)]
pub struct AccessEvidence {
    /// Last access time, when available.
    pub accessed: Option<SystemTime>,
    /// Last observed modification time, when available.
    pub modified: Option<SystemTime>,
    /// Last content or metadata change time, when available.
    pub changed: Option<SystemTime>,
    /// Time used to evaluate the age of the evidence.
    pub now: SystemTime,
}

impl AccessEvidence {
    /// Portable metadata has no trustworthy access time.
    pub fn from_stamp(stamp: &FileStamp, now: SystemTime) -> Self {
        let changed = stamp.change.and_then(|(seconds, nanos)| {
            let seconds = u64::try_from(seconds).ok()?;
            let nanos = u32::try_from(nanos).ok().filter(|n| *n < 1_000_000_000)?;
            SystemTime::UNIX_EPOCH.checked_add(Duration::new(seconds, nanos))
        });
        Self {
            accessed: None,
            modified: stamp.modified,
            changed,
            now,
        }
    }
}

/// A class together with the reason it was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    /// Workload class derived from the available evidence.
    pub class: WorkloadClass,
    /// Reason execution stopped or was skipped.
    pub reason: &'static str,
}

const HOT: Duration = Duration::from_secs(24 * 60 * 60);
const COLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn age(now: SystemTime, then: SystemTime) -> Option<Duration> {
    now.duration_since(then).ok()
}

fn unknown(reason: &'static str) -> Classification {
    Classification {
        class: WorkloadClass::Unknown,
        reason,
    }
}

/// Classifies a file deterministically. The result depends only on the
/// evidence, never on the current time being read implicitly.
pub fn classify(evidence: &AccessEvidence) -> Classification {
    classify_with_history(evidence, None, None)
}

/// Classify using optional continuous read observations. Missing or invalid
/// history can never establish that a file is cold.
pub fn classify_with_history(
    evidence: &AccessEvidence,
    file_id: Option<FileId>,
    history: Option<&ReadHistory>,
) -> Classification {
    let Some(modified) = evidence.modified else {
        return unknown("no modification time");
    };
    let Some(modified_age) = age(evidence.now, modified) else {
        return unknown("modification time is in the future");
    };
    let access_age = match evidence.accessed {
        Some(accessed) => match age(evidence.now, accessed) {
            Some(age) => Some(age),
            None => return unknown("access time is in the future"),
        },
        None => None,
    };
    // A recent modification or access already establishes activity. An
    // inconsistent metadata-change clock cannot make that evidence cold.
    if access_age.is_some_and(|age| age <= HOT) || modified_age <= HOT {
        return Classification {
            class: WorkloadClass::Hot,
            reason: "accessed or modified within a day",
        };
    }
    let changed_age = match evidence.changed {
        Some(changed) => match age(evidence.now, changed) {
            Some(age) => Some(age),
            None => return unknown("metadata change time is in the future"),
        },
        None => None,
    };
    if let Some(history) = history.filter(|history| Some(history.file_id) == file_id) {
        let Some(coverage) = age(evidence.now, history.observed_since) else {
            return unknown("read history starts in the future");
        };
        let last_read_age = match history.last_read {
            Some(read) if read >= history.observed_since => match age(evidence.now, read) {
                Some(age) => Some(age),
                None => return unknown("last read is in the future"),
            },
            Some(_) => return unknown("last read predates the observation"),
            None => None,
        };
        if history.reads_last_day > history.reads_last_month
            || (history.reads_last_month > 0) != last_read_age.is_some_and(|age| age < COLD)
            || (history.reads_last_day > 0) != last_read_age.is_some_and(|age| age < HOT)
        {
            return unknown("inconsistent read history");
        }
        if history.reads_last_day > 0 {
            return Classification {
                class: WorkloadClass::Hot,
                reason: "read within a day",
            };
        }
        if coverage >= COLD
            && last_read_age.is_none_or(|age| age >= COLD)
            && access_age.is_none_or(|age| age >= COLD)
            && modified_age >= COLD
            && changed_age.is_some_and(|age| age >= COLD)
        {
            return Classification {
                class: WorkloadClass::Cold,
                reason: "complete read history and metadata show 30 days without activity",
            };
        }
        if history.reads_last_month > 0 {
            return Classification {
                class: WorkloadClass::Warm,
                reason: "read within 30 days",
            };
        }
    }
    if access_age.is_some_and(|age| age < COLD)
        || modified_age < COLD
        || changed_age.is_some_and(|age| age < COLD)
    {
        Classification {
            class: WorkloadClass::Warm,
            reason: "some activity or change within 30 days",
        }
    } else {
        unknown("no complete read history")
    }
}

#[cfg(test)]
#[path = "workload_tests.rs"]
mod tests;
