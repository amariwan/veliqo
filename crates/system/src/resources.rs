//! Best-effort system metrics for adaptive scheduling.
//!
//! Every value is optional: a platform that cannot report a metric leaves it
//! `None` and scheduling falls back to the available parallelism.

use std::path::Path;
use veliqo_domain::ResourceSnapshot;

/// Samples scheduling metrics for the volume containing `path`.
///
/// The sample is advisory. It never authorizes skipping safety checks.
pub fn sample(path: &Path) -> ResourceSnapshot {
    ResourceSnapshot {
        available_disk_bytes: crate::free_space(path).ok(),
        low_power_mode: low_power_mode(),
        thermal_level: thermal_level(),
        parallelism: std::thread::available_parallelism().ok().map(|n| n.get()),
        load_average: load_average(),
        available_memory_bytes: available_memory(),
    }
}

/// Process-wide usage counters. Disk bytes reflect storage I/O attributed by
/// the operating system and can differ from bytes requested by the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessUsage {
    /// Highest resident set size reached during this process's lifetime.
    pub peak_resident_bytes: u64,
    /// Cumulative disk read bytes, when the platform reports them.
    pub disk_read_bytes: Option<u64>,
    /// Cumulative disk write bytes, when the platform reports them.
    pub disk_written_bytes: Option<u64>,
}

/// Sample native process counters. An unavailable counter remains unknown.
pub fn process_usage() -> Option<ProcessUsage> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // getrusage initializes the caller-owned structure on success.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
            return None;
        }
        let usage = unsafe { usage.assume_init() };
        let peak = u64::try_from(usage.ru_maxrss).ok()?;
        // Darwin reports bytes and Linux reports KiB.
        #[cfg(target_os = "linux")]
        let peak = peak.checked_mul(1024)?;
        #[cfg(target_os = "macos")]
        let (read, written) = {
            let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
            // proc_pid_rusage writes the v2 structure into this buffer.
            let result = unsafe {
                libc::proc_pid_rusage(
                    libc::getpid(),
                    libc::RUSAGE_INFO_V2,
                    info.as_mut_ptr().cast(),
                )
            };
            if result == 0 {
                let info = unsafe { info.assume_init() };
                (
                    Some(info.ri_diskio_bytesread),
                    Some(info.ri_diskio_byteswritten),
                )
            } else {
                (None, None)
            }
        };
        #[cfg(target_os = "linux")]
        let (read, written) = std::fs::read_to_string("/proc/self/io")
            .ok()
            .map(|io| {
                (
                    io_counter(&io, "read_bytes:"),
                    io_counter(&io, "write_bytes:"),
                )
            })
            .unwrap_or((None, None));
        Some(ProcessUsage {
            peak_resident_bytes: peak,
            disk_read_bytes: read,
            disk_written_bytes: written,
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn io_counter(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(name))?
        .trim()
        .parse()
        .ok()
}

/// One-minute load average where the platform exposes it.
pub fn load_average() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut load = [0f64; 1];
        // getloadavg fills the array on success.
        let n = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
        (n == 1).then_some(load[0])
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Memory available for new allocations, where the platform exposes it.
pub fn available_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        linux_available_memory()
    }
    #[cfg(target_os = "macos")]
    {
        macos_available_memory()
    }
    #[cfg(target_os = "windows")]
    {
        windows_available_memory()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_available_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib.saturating_mul(1024))
}

#[cfg(target_os = "macos")]
fn macos_available_memory() -> Option<u64> {
    let mut bytes = 0;
    // The bridge writes one scalar only on success.
    (unsafe { veliqo_macos_reclaimable_memory(&mut bytes) } == 1).then_some(bytes)
}

#[cfg(target_os = "windows")]
fn windows_available_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0).then_some(status.ullAvailPhys)
}

fn low_power_mode() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        crate::runtime_resources::windows::power_status().and_then(|(_, saver)| saver)
    }
    #[cfg(target_os = "macos")]
    {
        // The bridge returns 0/1 or -1 when the API is unavailable.
        match unsafe { veliqo_macos_low_power_mode() } {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

fn thermal_level() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        // NSProcessInfoThermalState values are mapped explicitly.
        match unsafe { veliqo_macos_thermal_state() } {
            0 => Some("nominal".into()),
            1 => Some("fair".into()),
            2 => Some("serious".into()),
            3 => Some("critical".into()),
            _ => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn veliqo_macos_reclaimable_memory(bytes: *mut u64) -> std::ffi::c_int;
    fn veliqo_macos_thermal_state() -> std::ffi::c_int;
    fn veliqo_macos_low_power_mode() -> std::ffi::c_int;
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
