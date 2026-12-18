//! Access performance decisions for a bounded native read sample.
//! Sample latency is not a prediction of future workload frequency.
use crate::efficiency::{self, Costs, Observation, Rates, Score};
use crate::workload::{AccessEvidence, WorkloadClass, classify_with_history};
use std::time::{Duration, SystemTime};
use veliqo_domain::access::{AccessProfile, PROFILE_WINDOW_SECONDS, PredictionSummary};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::fingerprint::FileFingerprint;
use veliqo_domain::optimization::ReadHistory;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Access activity classification used by policy.
pub enum AccessState {
    /// Frequently accessed.
    Hot,
    /// Moderately accessed.
    Warm,
    /// Infrequently accessed.
    Cold,
    /// Suitable for archival workload classification.
    Archival,
    /// Frequent writes were observed.
    WriteIntensive,
    /// The state could not be determined.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Observed pattern of file reads.
pub enum ReadPattern {
    /// Reads follow sequential offsets.
    Sequential,
    /// Reads occur at nonsequential offsets.
    Random,
    /// More than one read pattern was observed.
    Mixed,
    /// The state could not be determined.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Confidence assigned to an access prediction.
pub enum Confidence {
    /// The state could not be determined.
    Unknown,
    /// Low confidence in the observation.
    Low,
    /// Moderate confidence in the observation.
    Medium,
    /// The prediction uses a continuously observed access history.
    Continuous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Predicted access behavior for a file based on recorded observations.
pub struct AccessPrediction {
    /// Predicted access activity class.
    pub state: AccessState,
    /// Observed or inferred read pattern.
    pub pattern: ReadPattern,
    /// Confidence assigned to the prediction.
    pub confidence: Confidence,
}

/// Aggregate file access predictions into a summary.
pub fn summarize(predictions: &[AccessPrediction]) -> PredictionSummary {
    let mut summary = PredictionSummary::default();
    for prediction in predictions {
        let count = match prediction.state {
            AccessState::Hot => &mut summary.hot,
            AccessState::Warm => &mut summary.warm,
            AccessState::Cold | AccessState::Archival => &mut summary.cold,
            AccessState::WriteIntensive => &mut summary.write_intensive,
            AccessState::Unknown => &mut summary.unknown,
        };
        *count = count.saturating_add(1);
        summary.confidence_sum =
            summary
                .confidence_sum
                .saturating_add(match prediction.confidence {
                    Confidence::Unknown => 0,
                    Confidence::Low => 25,
                    Confidence::Medium => 60,
                    Confidence::Continuous => 100,
                });
    }
    summary
}

impl AccessPrediction {
    /// Return the workload classification associated with this value.
    pub fn workload(self) -> WorkloadClass {
        match self.state {
            AccessState::Hot | AccessState::WriteIntensive => WorkloadClass::Hot,
            AccessState::Warm => WorkloadClass::Warm,
            AccessState::Cold | AccessState::Archival => WorkloadClass::Cold,
            AccessState::Unknown => WorkloadClass::Unknown,
        }
    }

    /// Rewriting a frequently written file adds avoidable write amplification.
    pub fn protect(self, protect_hot: bool) -> bool {
        self.state == AccessState::WriteIntensive
            || (protect_hot && self.workload() == WorkloadClass::Hot)
    }

    /// Maximum sampled decode time above the fastest codec. Only continuous
    /// evidence of coldness permits a wider space saving tradeoff.
    pub fn decode_tolerance_percent(self) -> u8 {
        if self.pattern == ReadPattern::Random {
            return 0;
        }
        match (self.state, self.confidence) {
            (AccessState::Hot | AccessState::WriteIntensive, _) => 0,
            (AccessState::Warm, _) => 5,
            (AccessState::Cold | AccessState::Archival, Confidence::Continuous) => 25,
            _ => 10,
        }
    }
}

/// Partial samples can establish recent activity, never inactivity. A profile
/// must match the caller's live fingerprint before it is passed here.
pub fn predict(
    evidence: &AccessEvidence,
    id: Option<FileId>,
    history: Option<&ReadHistory>,
    profile: Option<&AccessProfile>,
) -> AccessPrediction {
    let classification = classify_with_history(evidence, id, history);
    let now = evidence
        .now
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    let profile = profile.filter(|p| {
        Some(p.file.id) == id
            && p.is_consistent()
            && now.is_some_and(|n| n >= p.last_seen && n - p.last_seen < PROFILE_WINDOW_SECONDS)
    });
    let mut prediction = AccessPrediction {
        state: match classification.class {
            WorkloadClass::Hot => AccessState::Hot,
            WorkloadClass::Warm => AccessState::Warm,
            WorkloadClass::Cold
                if evidence.modified.is_some_and(|modified| {
                    evidence
                        .now
                        .duration_since(modified)
                        .is_ok_and(|age| age >= Duration::from_secs(180 * 86400))
                }) =>
            {
                AccessState::Archival
            }
            WorkloadClass::Cold => AccessState::Cold,
            WorkloadClass::Unknown => AccessState::Unknown,
        },
        pattern: ReadPattern::Unknown,
        confidence: if classification.class == WorkloadClass::Cold {
            Confidence::Continuous
        } else {
            Confidence::Unknown
        },
    };
    if let (Some(p), Some(now)) = (profile, now) {
        let recent =
            |time: Option<i64>, seconds: i64| time.is_some_and(|t| now >= t && now - t < seconds);
        prediction.pattern = match (p.sequential_reads, p.random_reads) {
            (s, r) if u64::from(s) + u64::from(r) < 3 => ReadPattern::Unknown,
            (0, _) => ReadPattern::Random,
            (_, 0) => ReadPattern::Sequential,
            _ => ReadPattern::Mixed,
        };
        if p.writes >= 3 && p.writes >= p.reads && recent(p.last_write, 86400) {
            prediction.state = AccessState::WriteIntensive;
        } else if recent(p.last_read, 86400) || recent(p.last_write, 86400) {
            prediction.state = AccessState::Hot;
        } else if (recent(p.last_read, 30 * 86400) || recent(p.last_write, 30 * 86400))
            && !matches!(
                prediction.state,
                AccessState::Hot | AccessState::WriteIntensive
            )
        {
            prediction.state = AccessState::Warm;
        }
        if prediction.confidence != Confidence::Continuous
            || !matches!(prediction.state, AccessState::Cold | AccessState::Archival)
        {
            prediction.confidence = if p.reads.saturating_add(p.writes) >= 5 {
                Confidence::Medium
            } else {
                Confidence::Low
            };
        }
    }
    prediction
}

#[derive(Clone, Copy)]
/// Input observations for access analysis.
pub struct AccessInput<'a> {
    /// File identity and timestamps, when available.
    pub file: Option<FileFingerprint>,
    /// File identity used to look up access history.
    pub id: Option<FileId>,
    /// File timestamps and other access evidence supplied to the classifier.
    pub evidence: AccessEvidence,
    /// Optional read history from an observer that covers the stated interval.
    pub history: Option<&'a ReadHistory>,
}

/// Bound database requests while keeping predictions aligned with scan order.
/// A failed cache is ignored for the rest of the scan, and the error is returned
/// to the caller for reporting.
pub fn predict_files<'a>(
    files: impl IntoIterator<Item = AccessInput<'a>>,
    mut load: impl FnMut(&[FileFingerprint]) -> std::io::Result<Vec<Option<AccessProfile>>>,
) -> (Vec<AccessPrediction>, Option<std::io::Error>) {
    let mut files = files.into_iter();
    let mut predictions = Vec::new();
    let mut error = None;
    loop {
        let batch: Vec<_> = files.by_ref().take(1024).collect();
        if batch.is_empty() {
            break;
        }
        let keys: Vec<_> = batch.iter().filter_map(|input| input.file).collect();
        let profiles = if error.is_none() && !keys.is_empty() {
            match load(&keys) {
                Ok(profiles) if profiles.len() == keys.len() => profiles,
                Ok(_) => {
                    error = Some(std::io::Error::other(
                        "access profile batch length mismatch",
                    ));
                    Vec::new()
                }
                Err(e) => {
                    error = Some(e);
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let mut profiles = profiles.iter();
        for input in batch {
            let profile = if let Some(file) = input.file {
                profiles
                    .next()
                    .and_then(Option::as_ref)
                    .filter(|profile| profile.file == file)
            } else {
                None
            };
            predictions.push(predict(&input.evidence, input.id, input.history, profile));
        }
    }
    (predictions, error)
}

#[derive(Debug, Clone, Copy)]
/// Recorded access measurements used by the access engine.
pub struct AccessMeasurement {
    /// Random before, in nanoseconds.
    pub random_before_ns: u128,
    /// Random after, in nanoseconds.
    pub random_after_ns: u128,
    /// Sequential before, in nanoseconds.
    pub sequential_before_ns: u128,
    /// Sequential after, in nanoseconds.
    pub sequential_after_ns: u128,
}

impl AccessMeasurement {
    /// Check whether the estimated cost exceeds the percentage budget.
    pub fn exceeds_budget(&self, budget_percent: f64) -> bool {
        let overhead =
            |before: u128, after: u128| (after as f64 / before.max(1) as f64 - 1.0) * 100.0;
        overhead(self.random_before_ns, self.random_after_ns) > budget_percent
            || overhead(self.sequential_before_ns, self.sequential_after_ns) > budget_percent
    }

    /// Charge the larger positive delay in the bounded sample, with uncertainty.
    pub fn extra_sample_ns(&self) -> u64 {
        self.random_after_ns
            .saturating_sub(self.random_before_ns)
            .max(
                self.sequential_after_ns
                    .saturating_sub(self.sequential_before_ns),
            )
            .min(u128::from(u64::MAX)) as u64
    }

    /// Score the observation using the supplied costs and policy rates.
    pub fn score(&self, mut costs: Costs, rates: Rates) -> Score {
        costs.extra_read_ns = Some(Observation::projected(self.extra_sample_ns(), 25));
        efficiency::score(&costs, rates)
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
