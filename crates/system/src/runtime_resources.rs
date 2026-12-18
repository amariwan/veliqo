//! Interval telemetry for background scheduling. Missing counters remain unknown.
//! Device traffic is system wide; metadata latency is a filesystem probe.
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};
use veliqo_domain::ResourceSnapshot;

#[cfg(target_os = "windows")]
pub(crate) mod windows;

#[derive(Debug, Clone)]
/// One observation collected by the resource monitor.
pub struct Sample {
    /// System resource snapshot at sample time.
    pub resources: ResourceSnapshot,
    /// Observed CPU utilization fraction, if available.
    pub cpu_fraction: Option<f64>,
    /// Observed foreground CPU utilization fraction, if available.
    pub foreground_cpu_fraction: Option<f64>,
    /// Observed I/O throughput in bytes per second, if available.
    pub bytes_per_second: Option<u64>,
    /// Elapsed time for the metadata probe, or `Duration::MAX` if it failed.
    pub metadata_latency: Duration,
    /// Whether the machine is on battery power, if known.
    pub on_battery: Option<bool>,
}

#[derive(Default)]
/// Collects resource observations for runtime scheduling.
pub struct Monitor {
    previous: Option<Counters>,
    #[cfg(target_os = "windows")]
    disk: Option<windows::DiskCounter>,
}

struct Counters {
    at: Instant,
    cpu: Option<(u64, u64)>,
    foreground: Option<(u32, u64)>,
    devices: Option<BTreeMap<u64, (u64, u64)>>,
}

impl Monitor {
    /// Sample current resource conditions for the volume containing the path.
    pub fn sample(&mut self, path: &Path) -> Sample {
        let start = Instant::now();
        // A failed probe must not look like a fast, healthy filesystem.
        let metadata_latency = if std::fs::metadata(path).is_ok() {
            start.elapsed()
        } else {
            Duration::MAX
        };
        let current = Counters {
            at: Instant::now(),
            cpu: cpu_ticks(),
            foreground: foreground(),
            devices: devices(),
        };
        let (cpu_fraction, foreground_cpu_fraction, bytes_per_second) =
            self.previous.as_ref().map_or((None, None, None), |prev| {
                let elapsed = current.at.duration_since(prev.at).as_secs_f64();
                if elapsed <= 0.0 {
                    return (None, None, None);
                }
                let cpu =
                    prev.cpu
                        .zip(current.cpu)
                        .and_then(|((total_a, idle_a), (total_b, idle_b))| {
                            let total = total_b.checked_sub(total_a)?;
                            let idle = idle_b.checked_sub(idle_a)?;
                            (total > 0 && idle <= total)
                                .then_some((total - idle) as f64 / total as f64)
                        });
                let foreground =
                    prev.foreground
                        .zip(current.foreground)
                        .and_then(|((a, x), (b, y))| {
                            (a == b)
                                .then(|| y.checked_sub(x))
                                .flatten()
                                .map(|ns| ns as f64 / 1e9 / elapsed)
                        });
                let rate = prev
                    .devices
                    .as_ref()
                    .zip(current.devices.as_ref())
                    .and_then(|(a, b)| {
                        if a.is_empty() || a.keys().ne(b.keys()) {
                            return None;
                        }
                        let mut bytes = 0u64;
                        for (id, (read, written)) in b {
                            let (old_read, old_written) = a.get(id)?;
                            bytes = bytes
                                .checked_add(read.checked_sub(*old_read)?)?
                                .checked_add(written.checked_sub(*old_written)?)?;
                        }
                        Some((bytes as f64 / elapsed).min(u64::MAX as f64) as u64)
                    });
                (cpu, foreground, rate)
            });
        self.previous = Some(current);
        #[cfg(target_os = "windows")]
        let bytes_per_second = {
            if self.disk.is_none() {
                self.disk = windows::DiskCounter::new();
            }
            self.disk
                .as_mut()
                .and_then(windows::DiskCounter::sample)
                .or(bytes_per_second)
        };
        Sample {
            resources: super::resources::sample(path),
            cpu_fraction,
            foreground_cpu_fraction,
            bytes_per_second,
            metadata_latency,
            on_battery: battery(),
        }
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Device {
    id: u64,
    read: u64,
    written: u64,
}
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn veliqo_runtime_cpu(ticks: *mut u32) -> i32;
    fn veliqo_runtime_battery() -> i32;
    fn veliqo_runtime_foreground(pid: *mut i32, nanos: *mut u64) -> i32;
    fn veliqo_runtime_devices(out: *mut Device, capacity: i32) -> i32;
}

fn cpu_ticks() -> Option<(u64, u64)> {
    #[cfg(target_os = "windows")]
    {
        windows::cpu_ticks()
    }
    #[cfg(target_os = "macos")]
    {
        let mut ticks = [0u32; 4];
        // The bridge writes exactly four CPU state counters.
        if unsafe { veliqo_runtime_cpu(ticks.as_mut_ptr()) } != 1 {
            return None;
        }
        Some((
            ticks.iter().map(|n| u64::from(*n)).sum(),
            u64::from(ticks[2]),
        ))
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let mut fields = stat.lines().next()?.split_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        let ticks: Vec<u64> = fields
            .take(8)
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        if ticks.len() < 4 {
            return None;
        }
        Some((
            ticks.iter().try_fold(0u64, |a, b| a.checked_add(*b))?,
            ticks[3].checked_add(*ticks.get(4).unwrap_or(&0))?,
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

fn foreground() -> Option<(u32, u64)> {
    #[cfg(target_os = "windows")]
    {
        windows::foreground()
    }
    #[cfg(target_os = "macos")]
    {
        let (mut pid, mut nanos) = (0, 0);
        // Both pointers refer to initialized scalar output buffers.
        if unsafe { veliqo_runtime_foreground(&mut pid, &mut nanos) } != 1 {
            return None;
        }
        Some((u32::try_from(pid).ok()?, nanos))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

fn battery() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        windows::power_status().and_then(|(battery, _)| battery)
    }
    #[cfg(target_os = "macos")]
    {
        // The bridge returns -1 for an unavailable power source.
        match unsafe { veliqo_runtime_battery() } {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut found = false;
        let mut on_battery = false;
        for entry in std::fs::read_dir("/sys/class/power_supply").ok()? {
            let path = entry.ok()?.path();
            if std::fs::read_to_string(path.join("type")).ok()?.trim() == "Battery" {
                found = true;
                let status = std::fs::read_to_string(path.join("status")).ok()?;
                on_battery |= status.trim() == "Discharging";
            }
        }
        found.then_some(on_battery)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

fn devices() -> Option<BTreeMap<u64, (u64, u64)>> {
    #[cfg(target_os = "macos")]
    {
        let mut out = [Device::default(); 64];
        // Capacity is the length of the caller-owned output array.
        let count =
            usize::try_from(unsafe { veliqo_runtime_devices(out.as_mut_ptr(), 64) }).ok()?;
        if count == 0 || count > out.len() {
            return None;
        }
        Some(
            out[..count]
                .iter()
                .map(|d| (d.id, (d.read, d.written)))
                .collect(),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let mut out = BTreeMap::new();
        for entry in std::fs::read_dir("/sys/block").ok()? {
            let path = entry.ok()?.path();
            if !path.join("device").exists() {
                continue;
            }
            let id = std::fs::read_to_string(path.join("dev")).ok()?;
            let (major, minor) = id.trim().split_once(':')?;
            let id = (u64::from(major.parse::<u32>().ok()?) << 32)
                | u64::from(minor.parse::<u32>().ok()?);
            let stats = std::fs::read_to_string(path.join("stat")).ok()?;
            let fields: Vec<_> = stats.split_whitespace().collect();
            let read = fields.get(2)?.parse::<u64>().ok()?.checked_mul(512)?;
            let written = fields.get(6)?.parse::<u64>().ok()?.checked_mul(512)?;
            out.insert(id, (read, written));
        }
        (!out.is_empty()).then_some(out)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

#[cfg(test)]
#[path = "runtime_resources_tests.rs"]
mod tests;
