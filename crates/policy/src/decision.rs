//! Deterministic cost model for storage optimization candidates.
//!
//! The model turns measured and estimated facts into an explainable decision.
//! Its constants are engineering estimates, not measured promises: they order
//! and gate work, and they are provisional until validated on real workloads.
//! Safety never depends on this module; native comparison and identity checks
//! remain authoritative.

use crate::{
    efficiency::{self, Costs, Observation, Rates},
    workload::WorkloadClass,
};
use veliqo_domain::filesystem::Support;

/// How sensitive the surrounding workload is to added latency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LatencyClass {
    /// Foreground work; extra I/O is visible to a user.
    Interactive,
    /// The measured latency is within the responsive class.
    Responsive,
    /// Background maintenance.
    #[default]
    Background,
}

impl LatencyClass {
    /// Derives a latency class from a workload classification.
    pub fn from_workload(workload: WorkloadClass) -> Self {
        match workload {
            WorkloadClass::Hot => Self::Interactive,
            WorkloadClass::Warm => Self::Responsive,
            WorkloadClass::Cold | WorkloadClass::Unknown => Self::Background,
        }
    }
}

/// Everything the model considers for one candidate.
#[derive(Debug, Clone, Copy)]
pub struct CandidateFacts {
    /// Bytes the operation is expected to stop being stored twice.
    pub reclaimable_bytes: u64,
    /// Number of native ranges or extents the operation would touch.
    pub range_count: u32,
    /// Logical size of the file being optimized.
    pub target_bytes: u64,
    /// Predicted workload class for the candidate.
    pub workload: WorkloadClass,
    /// What the filesystem promises for this operation.
    pub backend: Support,
    /// Bytes of the target that already share storage elsewhere.
    pub already_shared_bytes: u64,
    /// Physical-to-logical ratio of an existing compression, if compressed.
    pub compressed_percent: Option<u8>,
    /// Latency class from the access performance analysis.
    pub latency: LatencyClass,
    /// Extra bytes read per reclaimed byte, in percent (100 = one extra read).
    pub read_amplification_percent: u32,
    /// Extra bytes written per reclaimed byte, in percent.
    pub write_amplification_percent: u32,
    /// Share of the target that consists of small extents.
    pub fragmentation_percent: u8,
    /// CPU headroom available to this run, in percent.
    pub cpu_headroom_percent: u8,
    /// I/O headroom available to this run, in percent.
    pub io_headroom_percent: u8,
}

impl Default for CandidateFacts {
    fn default() -> Self {
        Self {
            reclaimable_bytes: 0,
            range_count: 0,
            target_bytes: 0,
            workload: WorkloadClass::Unknown,
            backend: Support::Unsupported,
            already_shared_bytes: 0,
            compressed_percent: None,
            latency: LatencyClass::Background,
            read_amplification_percent: 100,
            write_amplification_percent: 0,
            fragmentation_percent: 0,
            cpu_headroom_percent: 100,
            io_headroom_percent: 100,
        }
    }
}

/// The decision and its reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assessment {
    /// Whether the candidate passed the policy assessment.
    pub accepted: bool,
    /// Higher is more valuable. Deterministic for identical facts.
    pub score: i64,
    /// Reason execution stopped or was skipped.
    pub reason: &'static str,
}

/// Below this an operation cannot amortize its own metadata work.
const MIN_RECLAIMABLE: u64 = 64 * 1024;
/// Metadata and queue cost attributed to each native range.
const RANGE_OVERHEAD: u64 = 16 * 1024;
/// A hot file must win clearly before it is worth disturbing.
const HOT_MIN_RECLAIMABLE: u64 = 4 * 1024 * 1024;
/// The share of the read cost counted against the permanent saving.
const IO_COST_DIVISOR: u64 = 4;

fn reject(reason: &'static str) -> Assessment {
    Assessment {
        accepted: false,
        score: 0,
        reason,
    }
}

fn percent(value: u64, percent: u64) -> u64 {
    ((u128::from(value) * u128::from(percent)) / 100).min(u128::from(u64::MAX)) as u64
}

/// Evaluates one candidate deterministically.
pub fn assess(facts: &CandidateFacts) -> Assessment {
    if facts.backend == Support::Unsupported {
        return reject("filesystem does not support this operation");
    }
    if facts.reclaimable_bytes == 0 {
        return reject("nothing to reclaim");
    }
    if facts.cpu_headroom_percent < 10 || facts.io_headroom_percent < 5 {
        return reject("foreground resource protection");
    }

    // Already-shared bytes cannot be reclaimed again. Compressed bytes
    // contribute only their estimated physical size.
    let after_sharing = facts
        .reclaimable_bytes
        .saturating_sub(facts.already_shared_bytes);
    let physical_percent = facts.compressed_percent.map_or(100, |p| p.min(100));
    let effective = percent(after_sharing, u64::from(physical_percent));
    if effective < MIN_RECLAIMABLE {
        return reject("below the minimum profitable size");
    }
    if facts.workload == WorkloadClass::Hot && effective < HOT_MIN_RECLAIMABLE {
        return reject("hot workload needs a larger win");
    }

    let fragmentation = 100 + u64::from(facts.fragmentation_percent.min(100));
    let range_cost = percent(u64::from(facts.range_count) * RANGE_OVERHEAD, fragmentation);
    let amplification = u64::from(
        facts
            .read_amplification_percent
            .saturating_add(facts.write_amplification_percent),
    );
    let io_cost = percent(effective, amplification) / IO_COST_DIVISOR;
    let latency_cost = match facts.latency {
        LatencyClass::Interactive => percent(effective, 25),
        LatencyClass::Responsive => percent(effective, 10),
        LatencyClass::Background => 0,
    };
    let cold_bonus = if facts.workload == WorkloadClass::Cold {
        percent(effective, 10)
    } else {
        0
    };

    let costs = range_cost
        .saturating_add(io_cost)
        .saturating_add(latency_cost);
    let assessed = efficiency::score(
        &Costs {
            reclaimable_bytes: Some(Observation::projected(
                effective,
                if facts.backend == Support::Conditional {
                    5
                } else {
                    0
                },
            )),
            policy_cost_bytes: costs,
            ..Default::default()
        },
        Rates::default(),
    );
    let score = (assessed.net_bytes + i128::from(cold_bonus)).clamp(0, i128::from(u64::MAX)) as u64;
    let threshold = match facts.latency {
        LatencyClass::Interactive => 1024 * 1024,
        LatencyClass::Responsive => 256 * 1024,
        LatencyClass::Background => 64 * 1024,
    };
    if score < threshold {
        return Assessment {
            accepted: false,
            score: score as i64,
            reason: "fragmentation and access cost exceed the win",
        };
    }
    Assessment {
        accepted: true,
        score: score.min(i64::MAX as u64) as i64,
        reason: match facts.workload {
            WorkloadClass::Hot => "accepted: win justifies foreground cost",
            WorkloadClass::Cold => "accepted: cold data, durable saving",
            _ => "accepted: saving dominates cost",
        },
    }
}

#[cfg(test)]
#[path = "decision_tests.rs"]
mod tests;
