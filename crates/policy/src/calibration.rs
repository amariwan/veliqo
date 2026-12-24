//! Conservative calibration of benefit forecasts using comparable observations.
//!
//! File allocation changes and attributable physical reclamation are different
//! metrics. A volume free-space delta is never treated as either.
use std::collections::VecDeque;

const WINDOW: usize = 64;
const MIN_PAIRS: usize = 3;

/// What a forecast and its observations measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// Reduction in the allocation reported for an individual file.
    FileAllocation,
    /// Physical space proven to have been released by the operation.
    PhysicalReclamation,
}

/// Keep separate histories for different filesystems, operations and metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Filesystem identity or explicitly chosen filesystem class.
    pub filesystem: String,
    /// Operation being forecast.
    pub operation: String,
    /// Unit and attribution of the benefit.
    pub metric: Metric,
}

/// Evidence obtained after an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Filesystem allocation of one file before and after the operation.
    FileAllocation {
        /// Allocation before the operation.
        before: u64,
        /// Allocation after the operation.
        after: u64,
    },
    /// Physical release established independently of volume free-space changes.
    AttributedPhysical(u64),
    /// A volume-wide delta, which may include unrelated activity.
    VolumeDelta(i64),
    /// No reliable observation was available.
    Unknown,
}

/// A conservative forecast based on the worst observed overestimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forecast {
    /// Original estimate.
    pub predicted_bytes: u64,
    /// Lower bound from history, absent when evidence is insufficient.
    pub lower_bound_bytes: Option<u64>,
    /// Relative uncertainty, rounded up to whole percent.
    pub uncertainty_percent: u8,
    /// Number of comparable paired samples.
    pub paired_samples: usize,
    /// Number of samples without a comparable observation.
    pub missing_samples: usize,
}

/// Bounded, explicitly scoped history. Missing observations prevent a bound.
pub struct Calibration {
    scope: Scope,
    samples: VecDeque<(u64, Option<u64>)>,
}

impl Calibration {
    /// Start a new history for one operation and metric.
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            samples: VecDeque::new(),
        }
    }

    /// Record a prediction and its outcome. Reject observations from other scopes.
    pub fn record(&mut self, scope: &Scope, predicted: u64, outcome: Outcome) -> bool {
        if scope != &self.scope {
            return false;
        }
        let observed = match (scope.metric, outcome) {
            (Metric::FileAllocation, Outcome::FileAllocation { before, after }) => {
                Some(before.saturating_sub(after))
            }
            (Metric::PhysicalReclamation, Outcome::AttributedPhysical(bytes)) => Some(bytes),
            _ => None,
        };
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back((predicted, observed));
        true
    }

    /// Never increase the original estimate. A missing sample prevents a bound.
    pub fn forecast(&self, predicted: u64) -> Forecast {
        let paired = self
            .samples
            .iter()
            .filter(|(p, o)| *p > 0 && o.is_some())
            .count();
        let missing = self.samples.len() - paired;
        let mut result = Forecast {
            predicted_bytes: predicted,
            lower_bound_bytes: None,
            uncertainty_percent: 100,
            paired_samples: paired,
            missing_samples: missing,
        };
        if paired < MIN_PAIRS || missing != 0 {
            return result;
        }
        let mut lower = predicted;
        for &(estimate, observed) in &self.samples {
            let observed = observed.expect("all samples are paired");
            let bound =
                u128::from(predicted) * u128::from(observed.min(estimate)) / u128::from(estimate);
            lower = lower.min(bound as u64);
        }
        result.lower_bound_bytes = Some(lower);
        result.uncertainty_percent = if predicted == 0 {
            0
        } else {
            (u128::from(predicted - lower) * 100).div_ceil(u128::from(predicted)) as u8
        };
        result
    }
}

impl Forecast {
    /// Convert a supported bound to the policy score's conservative benefit.
    pub fn benefit(self) -> Option<crate::efficiency::Observation> {
        self.lower_bound_bytes.map(|_| {
            crate::efficiency::Observation::projected(
                self.predicted_bytes,
                self.uncertainty_percent,
            )
        })
    }
}

#[cfg(test)]
#[path = "calibration_tests.rs"]
mod tests;
