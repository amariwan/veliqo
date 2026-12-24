//! Measurements retain their scope. Missing counters are never treated as zero.
use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
/// Device write observations used to estimate optimization overhead.
pub struct DeviceWrites {
    /// Stable only for the lifetime of the OS device registration.
    pub device: String,
    /// Host writes observed at the block driver, not NAND programming.
    pub host_written_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
/// Device health observations used by efficiency reporting.
pub struct DeviceHealth {
    /// Device identifier for the file.
    pub device: String,
    /// NVMe percentage used as reported by the controller; not a lifespan prediction.
    pub percentage_used: Option<u64>,
    /// Controller health status, if available.
    pub health_passed: Option<bool>,
    /// NVMe host data units written, each representing 512,000 bytes.
    pub host_written_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Reported efficiency estimates and the evidence behind them.
pub struct EfficiencyReport {
    /// Wall, in seconds.
    pub wall_seconds: f64,
    /// Process cpu, in seconds.
    pub process_cpu_seconds: Option<f64>,
    /// OS attributed process disk writes; not application payload or device writes.
    pub process_disk_written_bytes: Option<u64>,
    /// Successful data payload submissions by Veliqo; excludes metadata and clones.
    pub submitted_payload_bytes: Option<u64>,
    /// Filesystem written, in bytes.
    pub filesystem_written_bytes: Option<u64>,
    /// Device-level host write counters, if available.
    pub device_host_writes: Option<Vec<DeviceWrites>>,
    /// Physical media written, in bytes.
    pub physical_media_written_bytes: Option<u64>,
    /// Device health observation, if available.
    pub device_health: Option<DeviceHealth>,
    /// Reason work was deferred by the scheduler, if any.
    pub scheduling_deferral: Option<String>,
    /// Number of operations skipped by the payload budget.
    pub payload_budget_skips: u64,
    /// Package energy, when a single supported package counter is available.
    pub cpu_package_joules: Option<f64>,
    /// Thermal state before the run, if available.
    pub thermal_before: Option<String>,
    /// Thermal state after the run, if available.
    pub thermal_after: Option<String>,
    /// Change in filesystem reported free space on the first root's volume; includes other activity.
    pub volume_free_change_bytes: Option<i64>,
    /// Allocation accounting from successful actions, not verified device recovery.
    pub accounted_reduction_bytes: Option<u64>,
    /// Accounted reduction divided by process CPU seconds.
    pub accounted_bytes_per_cpu_second: Option<f64>,
    /// Accounted reduction divided by measured package energy.
    pub accounted_bytes_per_package_joule: Option<f64>,
    /// Accounted reduction divided by submitted payload bytes.
    pub accounted_bytes_per_submitted_byte: Option<f64>,
    /// Accounted reduction divided by process disk writes.
    pub accounted_bytes_per_process_disk_written_byte: Option<f64>,
    /// Process attribution divided by Veliqo payload; not device write amplification.
    pub process_disk_bytes_per_submitted_byte: Option<f64>,
    /// Logical scan throughput in bytes per second of discovery time.
    pub scanned_logical_bytes_per_second: Option<f64>,
    /// Logical bytes of files actually changed by successful actions.
    pub optimized_logical_bytes: Option<u64>,
    /// Accounted optimization throughput in bytes per second.
    pub optimization_bytes_per_second: Option<f64>,
    /// Number of operations deferred by cooldown.
    pub cooldown_skips: u64,
}

fn ratio(bytes: Option<u64>, cost: Option<f64>) -> Option<f64> {
    let (bytes, cost) = bytes.zip(cost)?;
    if !cost.is_finite() || cost <= 0.0 {
        return None;
    }
    let value = bytes as f64 / cost;
    value.is_finite().then_some(value)
}

impl EfficiencyReport {
    /// Finalize ratio fields from the accumulated counters.
    pub fn finish_ratios(&mut self, scanned_logical_bytes: u64, scan_ns: u128) {
        self.accounted_bytes_per_cpu_second =
            ratio(self.accounted_reduction_bytes, self.process_cpu_seconds);
        self.accounted_bytes_per_package_joule =
            ratio(self.accounted_reduction_bytes, self.cpu_package_joules);
        self.accounted_bytes_per_submitted_byte = ratio(
            self.accounted_reduction_bytes,
            self.submitted_payload_bytes.map(|n| n as f64),
        );
        self.accounted_bytes_per_process_disk_written_byte = ratio(
            self.accounted_reduction_bytes,
            self.process_disk_written_bytes.map(|n| n as f64),
        );
        self.process_disk_bytes_per_submitted_byte = ratio(
            self.process_disk_written_bytes,
            self.submitted_payload_bytes.map(|n| n as f64),
        );
        self.scanned_logical_bytes_per_second = ratio(
            Some(scanned_logical_bytes),
            Some(scan_ns as f64 / 1_000_000_000.0),
        );
        self.optimization_bytes_per_second =
            ratio(self.optimized_logical_bytes, Some(self.wall_seconds));
    }
}

#[cfg(test)]
#[path = "efficiency_tests.rs"]
mod tests;
