//! Best effort interval counters. Device counters are system wide and may
//! include unrelated I/O. No counter here measures flash media programming.
use std::{collections::BTreeMap, path::Path, time::Instant};
use veliqo_domain::efficiency::{DeviceWrites, EfficiencyReport};

#[derive(Debug)]
/// One observation collected by the resource monitor.
pub struct Sample {
    at: Instant,
    cpu_seconds: Option<f64>,
    process_written: Option<u64>,
    devices: Option<BTreeMap<String, u64>>,
    package_uj: Option<(String, u64)>,
    thermal: Option<String>,
    free: Option<u64>,
}

/// Sample for metrics.
pub fn sample(path: &Path) -> Sample {
    Sample {
        at: Instant::now(),
        cpu_seconds: cpu_seconds(),
        process_written: process_written(),
        devices: device_counters(),
        package_uj: package_energy(),
        thermal: super::resources::sample(path).thermal_level,
        free: super::volume_free_space(path).ok(),
    }
}

/// A changed device set, reset or counter wrap invalidates the interval.
fn device_delta(
    before: Option<BTreeMap<String, u64>>,
    after: Option<BTreeMap<String, u64>>,
) -> Option<Vec<DeviceWrites>> {
    let (before, after) = before.zip(after)?;
    if before.is_empty() || before.keys().ne(after.keys()) {
        return None;
    }
    after
        .into_iter()
        .map(|(device, value)| {
            let bytes = value.checked_sub(*before.get(&device)?)?;
            Some(DeviceWrites {
                device,
                host_written_bytes: bytes,
            })
        })
        .collect()
}

/// Interval for metrics.
pub fn interval(before: Sample, after: Sample) -> EfficiencyReport {
    let package = before
        .package_uj
        .zip(after.package_uj)
        .and_then(|((a, x), (b, y))| {
            (a == b)
                .then(|| y.checked_sub(x))
                .flatten()
                .map(|n| n as f64 / 1_000_000.0)
        });
    let free = before
        .free
        .zip(after.free)
        .and_then(|(a, b)| i64::try_from(i128::from(b) - i128::from(a)).ok());
    EfficiencyReport {
        wall_seconds: after.at.duration_since(before.at).as_secs_f64(),
        process_cpu_seconds: before
            .cpu_seconds
            .zip(after.cpu_seconds)
            .and_then(|(a, b)| (b >= a).then_some(b - a)),
        process_disk_written_bytes: before
            .process_written
            .zip(after.process_written)
            .and_then(|(a, b)| b.checked_sub(a)),
        device_host_writes: device_delta(before.devices, after.devices),
        cpu_package_joules: package,
        thermal_before: before.thermal,
        thermal_after: after.thermal,
        volume_free_change_bytes: free,
        ..Default::default()
    }
}

#[cfg(unix)]
fn cpu_seconds() -> Option<f64> {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // getrusage initializes the struct on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return None;
    }
    let seconds = |t: libc::timeval| {
        (t.tv_sec >= 0 && (0..1_000_000).contains(&t.tv_usec))
            .then_some(t.tv_sec as f64 + t.tv_usec as f64 / 1_000_000.0)
    };
    Some(seconds(usage.ru_utime)? + seconds(usage.ru_stime)?)
}
#[cfg(not(unix))]
fn cpu_seconds() -> Option<f64> {
    None
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn veliqo_process_disk_writes(value: *mut u64) -> i32;
    fn veliqo_device_counters(out: *mut DeviceCounter, capacity: i32) -> i32;
}
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DeviceCounter {
    id: u64,
    bytes: u64,
}

fn process_written() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut bytes = 0;
        // The bridge writes one scalar only on success.
        (unsafe { veliqo_process_disk_writes(&mut bytes) } == 1).then_some(bytes)
    }
    #[cfg(target_os = "linux")]
    {
        let io = std::fs::read_to_string("/proc/self/io").ok()?;
        io.lines()
            .find_map(|line| line.strip_prefix("write_bytes:")?.trim().parse().ok())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

fn device_counters() -> Option<BTreeMap<String, u64>> {
    #[cfg(target_os = "macos")]
    {
        let mut counters = [DeviceCounter::default(); 64];
        // The bridge respects capacity and rejects truncated inventories.
        let count = unsafe { veliqo_device_counters(counters.as_mut_ptr(), 64) };
        let count = usize::try_from(count).ok()?;
        if count == 0 || count > counters.len() {
            return None;
        }
        Some(
            counters[..count]
                .iter()
                .map(|c| (format!("ioreg:{}", c.id), c.bytes))
                .collect(),
        )
    }
    #[cfg(target_os = "linux")]
    {
        // Whole block devices only. Exclude partitions and virtual stacks to
        // avoid counting the same host write at multiple layers.
        let mut result = BTreeMap::new();
        for entry in std::fs::read_dir("/sys/block").ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.path().join("device").exists() {
                continue;
            }
            let stats = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let sectors: u64 = stats.split_whitespace().nth(6)?.parse().ok()?;
            let id = std::fs::read_to_string(entry.path().join("dev")).ok()?;
            result.insert(
                format!("block:{name}:{}", id.trim()),
                sectors.checked_mul(512)?,
            );
        }
        (!result.is_empty()).then_some(result)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

fn package_energy() -> Option<(String, u64)> {
    #[cfg(target_os = "linux")]
    {
        let mut found = None;
        for entry in std::fs::read_dir("/sys/class/powercap").ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("intel-rapl:") || name.matches(':').count() != 1 {
                continue;
            }
            let label = std::fs::read_to_string(entry.path().join("name")).ok()?;
            if !label.trim().starts_with("package-") {
                continue;
            }
            // Do not add package and nested core counters or silently omit packages.
            if found.is_some() {
                return None;
            }
            let value = std::fs::read_to_string(entry.path().join("energy_uj"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            found = Some((name, value));
        }
        found
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
#[path = "metrics_tests.rs"]
mod tests;

/// Read an explicitly configured device using smartctl. Its exit status is
/// a bit mask: bits 0..2 indicate invocation/read errors, higher bits health.
pub fn device_health(
    policy: &veliqo_domain::optimization::EndurancePolicy,
) -> Option<veliqo_domain::efficiency::DeviceHealth> {
    use std::process::{Command, Stdio};
    use std::time::Duration;
    let mut child = Command::new(&policy.smartctl)
        .args(["-j", "-H", "-A", "-n", "standby"])
        .arg(&policy.device)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.code().is_none_or(|code| code & 7 != 0) {
                    return None;
                }
                let output = child.wait_with_output().ok()?;
                let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
                return parse_health(&json, &policy.device);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn parse_health(
    json: &serde_json::Value,
    device: &Path,
) -> Option<veliqo_domain::efficiency::DeviceHealth> {
    let log = &json["nvme_smart_health_information_log"];
    let percentage_used = log["percentage_used"].as_u64();
    let health_passed = json["smart_status"]["passed"].as_bool();
    let host_written_bytes = log["data_units_written"]
        .as_u64()
        .and_then(|n| n.checked_mul(512_000));
    if percentage_used.is_none() && health_passed.is_none() && host_written_bytes.is_none() {
        return None;
    }
    Some(veliqo_domain::efficiency::DeviceHealth {
        device: device.display().to_string(),
        percentage_used,
        health_passed,
        host_written_bytes,
    })
}

#[cfg(test)]
#[path = "metrics_health_tests.rs"]
mod health_tests;
