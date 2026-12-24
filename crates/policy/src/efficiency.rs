//! Deterministic, conservative scoring in byte-equivalent units.
//!
//! Rates are policy preferences, not hardware measurements. Projections carry
//! uncertainty and missing hardware counters remain missing.
use veliqo_domain::ResourceSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// An observation supplied to the access analysis pipeline.
pub struct Observation {
    /// Observed quantity in the unit of the containing cost or benefit field.
    pub value: u64,
    /// Relative error bound used for scoring, from 0 to 100 percent.
    pub uncertainty_percent: u8,
}

impl Observation {
    /// Construct an observation with no estimated uncertainty.
    pub fn measured(value: u64) -> Self {
        Self {
            value,
            uncertainty_percent: 0,
        }
    }

    /// Construct an estimate with its relative error bound capped at 100 percent.
    pub fn projected(value: u64, uncertainty_percent: u8) -> Self {
        Self {
            value,
            uncertainty_percent: uncertainty_percent.min(100),
        }
    }

    fn lower(self) -> u64 {
        (u128::from(self.value) * u128::from(100 - self.uncertainty_percent.min(100)) / 100) as u64
    }

    fn upper(self) -> u64 {
        // Costs are upper bounds: fractional units must round up.
        let numerator =
            u128::from(self.value) * u128::from(100 + u16::from(self.uncertainty_percent.min(100)));
        u64::try_from(numerator.div_ceil(100)).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, Copy, Default)]
/// Estimated costs used when scoring an optimization.
pub struct Costs {
    /// Reclaimable, in bytes.
    pub reclaimable_bytes: Option<Observation>,
    /// Already shared, in bytes.
    pub already_shared_bytes: u64,
    /// Additional byte-equivalent costs from an operation specific policy.
    pub policy_cost_bytes: u64,
    /// Elapsed worker time, not CPU time.
    pub worker_ns: Option<Observation>,
    /// Cpu, in nanoseconds.
    pub cpu_ns: Option<Observation>,
    /// Attributable package energy in microjoules, if observed or estimated.
    pub package_microjoules: Option<Observation>,
    /// Device host writes, when attributable; system wide counters are not attributable.
    pub device_write_bytes: Option<Observation>,
    /// Submitted, in bytes.
    pub submitted_bytes: Option<Observation>,
    /// Extra read, in nanoseconds.
    pub extra_read_ns: Option<Observation>,
    /// Number of new filesystem extents, if known.
    pub new_extents: Option<Observation>,
    /// Temporary, in bytes.
    pub temporary_bytes: Option<Observation>,
}

#[derive(Debug, Clone, Copy)]
/// Rates used to convert estimated costs into a common score.
pub struct Rates {
    /// Bytes per worker, in milliseconds.
    pub bytes_per_worker_ms: u64,
    /// Bytes per cpu, in milliseconds.
    pub bytes_per_cpu_ms: u64,
    /// Byte equivalent assigned to one joule of package energy.
    pub bytes_per_joule: u64,
    /// Write cost, in percent.
    pub write_cost_percent: u32,
    /// Bytes per read, in milliseconds.
    pub bytes_per_read_ms: u64,
    /// Byte equivalent assigned to one new extent.
    pub bytes_per_extent: u64,
    /// Temporary cost, in percent.
    pub temporary_cost_percent: u32,
    /// Per missing cost category, as a percentage of the lower bound on savings.
    pub unknown_cost_percent: u32,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            bytes_per_worker_ms: 16 * 1024,
            bytes_per_cpu_ms: 16 * 1024,
            bytes_per_joule: 256 * 1024,
            write_cost_percent: 15,
            bytes_per_read_ms: 32 * 1024,
            bytes_per_extent: 4096,
            temporary_cost_percent: 5,
            unknown_cost_percent: 2,
        }
    }
}

impl Rates {
    /// Choose policy rates using the current resource snapshot.
    pub fn for_resources(resources: &ResourceSnapshot) -> Self {
        let mut rates = Self::default();
        if resources.pressure_reason().is_some() {
            rates.bytes_per_worker_ms = rates.bytes_per_worker_ms.saturating_mul(4);
            rates.bytes_per_cpu_ms = rates.bytes_per_cpu_ms.saturating_mul(4);
            rates.temporary_cost_percent = 20;
        }
        rates
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The resulting score and its associated cost estimate.
pub struct Score {
    /// Conservative reclaimable bytes after accounting for existing sharing.
    pub savings_lower_bound: u64,
    /// Conservative upper estimate of costs in byte equivalents.
    pub cost_upper_bound: u64,
    /// Number of cost categories without an observation.
    pub unknown_categories: u32,
    /// Net, in bytes.
    pub net_bytes: i128,
}

fn scaled(value: u64, rate: u64, divisor: u64) -> u64 {
    // Keep even sub-unit costs in the conservative score.
    let numerator = u128::from(value) * u128::from(rate);
    u64::try_from(numerator.div_ceil(u128::from(divisor))).unwrap_or(u64::MAX)
}

/// Score only attributable costs. Missing observations incur a policy penalty;
/// the penalty is never reported as a measured energy or write value.
pub fn score(costs: &Costs, rates: Rates) -> Score {
    let savings = costs
        .reclaimable_bytes
        .map_or(0, Observation::lower)
        .saturating_sub(costs.already_shared_bytes);
    let mut total = costs.policy_cost_bytes;
    let mut unknown = 0u32;
    let mut add = |value: Option<Observation>, rate: u64, divisor: u64| {
        if let Some(value) = value {
            total = total.saturating_add(scaled(value.upper(), rate, divisor));
        } else {
            unknown = unknown.saturating_add(1);
        }
    };
    add(costs.worker_ns, rates.bytes_per_worker_ms, 1_000_000);
    add(costs.cpu_ns, rates.bytes_per_cpu_ms, 1_000_000);
    add(costs.package_microjoules, rates.bytes_per_joule, 1_000_000);
    add(
        costs.device_write_bytes,
        u64::from(rates.write_cost_percent),
        100,
    );
    add(
        costs.submitted_bytes,
        u64::from(rates.write_cost_percent),
        100,
    );
    add(costs.extra_read_ns, rates.bytes_per_read_ms, 1_000_000);
    add(costs.new_extents, rates.bytes_per_extent, 1);
    add(
        costs.temporary_bytes,
        u64::from(rates.temporary_cost_percent),
        100,
    );
    total = total.saturating_add(scaled(
        savings,
        u64::from(rates.unknown_cost_percent).saturating_mul(u64::from(unknown)),
        100,
    ));
    Score {
        savings_lower_bound: savings,
        cost_upper_bound: total,
        unknown_categories: unknown,
        net_bytes: i128::from(savings) - i128::from(total),
    }
}

/// A prior attempt is cooled down even if its timestamp is in the future.
pub fn cooling_down(last_ms: Option<u128>, now_ms: u128, cooldown_seconds: u64) -> bool {
    cooldown_seconds > 0
        && last_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < u128::from(cooldown_seconds) * 1000)
}

#[cfg(test)]
#[path = "efficiency_tests.rs"]
mod tests;
