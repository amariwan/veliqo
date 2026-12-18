//! Windows counters are best effort; inaccessible processes and counters stay unknown.
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME},
    System::{
        Performance::{
            PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
            PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
            PdhGetFormattedCounterValue, PdhOpenQueryW,
        },
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        Threading::{
            GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

pub(super) fn cpu_ticks() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // The three output pointers remain valid for the duration of the call.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some((ticks(kernel).checked_add(ticks(user))?, ticks(idle)))
}

pub(super) fn foreground() -> Option<(u32, u64)> {
    // Window and process handles are queried without requesting elevated access.
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut pid = 0;
        if GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let ok = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        // FILETIME units are 100 ns; the common sampler expects nanoseconds.
        Some((
            pid,
            ticks(kernel).checked_add(ticks(user))?.checked_mul(100)?,
        ))
    }
}

pub(crate) fn power_status() -> Option<(Option<bool>, Option<bool>)> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // The API initializes the caller-owned status structure on success.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    let battery = match status.ACLineStatus {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    };
    let saver = match status.SystemStatusFlag {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some((battery, saver))
}

/// A persistent PDH query is needed for rate counters. Closing the query also
/// releases its counter. A missing or uninitialized counter returns None.
pub(super) struct DiskCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}
impl DiskCounter {
    pub(super) fn new() -> Option<Self> {
        let path: Vec<u16> = "\\PhysicalDisk(_Total)\\Disk Bytes/sec\0"
            .encode_utf16()
            .collect();
        let (mut query, mut counter) = (std::ptr::null_mut(), std::ptr::null_mut());
        // The UTF-16 counter name is NUL terminated and lives through the call.
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query);
        }
        Some(Self { query, counter })
    }

    pub(super) fn sample(&mut self) -> Option<u64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // The query and counter stay alive until Drop; value is caller-owned.
        unsafe {
            if PdhCollectQueryData(self.query) != 0
                || PdhGetFormattedCounterValue(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    std::ptr::null_mut(),
                    &mut value,
                ) != 0
                || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
            {
                return None;
            }
            let rate = value.Anonymous.doubleValue;
            (rate.is_finite() && rate >= 0.0).then_some(rate as u64)
        }
    }
}
impl Drop for DiskCounter {
    fn drop(&mut self) {
        // This instance owns the query and its counter.
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}
