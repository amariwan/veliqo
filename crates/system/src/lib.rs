//! Platform capability and resource checks.
use std::{io, path::Path};
use veliqo_domain::report::{ReasonCode, SkipCount};
pub mod events;

/// Preserve the legacy numeric report field while recording an unavailable query.
pub fn record_free_space(
    result: io::Result<u64>,
    phase: &str,
    skipped: &mut Vec<SkipCount>,
) -> u64 {
    match result {
        Ok(bytes) => bytes,
        Err(error) => {
            skipped.push(SkipCount {
                reason_code: ReasonCode::IoError,
                message: format!("free space {phase} unavailable: {error}"),
                count: 1,
            });
            0
        }
    }
}

/// Best-effort free-space query for the filesystem containing `path`.
pub fn free_space(path: &Path) -> io::Result<u64> {
    #[cfg(target_os = "macos")]
    {
        veliqo_apfs::sys::free_space(path)
    }
    #[cfg(target_os = "linux")]
    {
        free_space_statvfs(path)
    }
    #[cfg(target_os = "windows")]
    {
        free_space_windows(path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "free-space query unavailable",
        ))
    }
}

/// Filesystem-reported free capacity. This is a volume-wide observation and
/// may change due to snapshots, delayed allocation or unrelated activity.
pub fn volume_free_space(path: &Path) -> io::Result<u64> {
    #[cfg(target_os = "linux")]
    {
        statvfs_space(path, false)
    }
    #[cfg(target_os = "windows")]
    {
        windows_space(path, false)
    }
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        // statfs initializes stat on success.
        if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        stat.f_bfree
            .checked_mul(u64::from(stat.f_bsize))
            .ok_or_else(|| io::Error::other("free space exceeds u64"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume space unavailable",
        ))
    }
}

/// Validate apfs path for lib.
pub fn validate_apfs_path(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        veliqo_apfs::sys::require_apfs(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "APFS is unavailable on this platform",
        ))
    }
}

#[cfg(target_os = "linux")]
fn free_space_statvfs(path: &Path) -> io::Result<u64> {
    statvfs_space(path, true)
}

#[cfg(target_os = "linux")]
fn statvfs_space(path: &Path, available: bool) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let blocks = if available { st.f_bavail } else { st.f_bfree };
    let bytes = u128::from(blocks) * u128::from(st.f_frsize);
    u64::try_from(bytes).map_err(|_| io::Error::other("free-space value exceeds u64"))
}

#[cfg(target_os = "windows")]
fn free_space_windows(path: &Path) -> io::Result<u64> {
    windows_space(path, true)
}

#[cfg(target_os = "windows")]
fn windows_space(path: &Path, available: bool) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    // Walk up to an existing path to query volume.
    let mut p = path.to_path_buf();
    while !p.is_dir() {
        if !p.pop() {
            p = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            break;
        }
    }
    let mut wide: Vec<u16> = p.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut avail: u64 = 0;
    let mut total_free: u64 = 0;
    // The UTF-16 directory name is NUL terminated and remains live for the call.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail as *mut u64,
            std::ptr::null_mut(),
            &mut total_free,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if available { avail } else { total_free })
}

mod backend;
#[cfg(any(target_os = "windows", target_os = "linux"))]
pub use backend::CompressionEvaluation;
pub use backend::NativeBackend;
pub mod metrics;
pub mod performance;
pub mod resources;
pub mod runtime_resources;

#[cfg(target_os = "macos")]
mod macos;

/// Run the native backend when all roots support its safety requirements.
/// Returns None when portable discovery is required.
pub fn try_native(
    config: &veliqo_domain::optimization::OptimizeConfig,
    cancel: &veliqo_domain::optimization::CancellationToken,
) -> Option<io::Result<veliqo_domain::report::RunReport>> {
    try_native_with_progress(config, cancel, &mut veliqo_domain::progress::NoProgress)
}

/// Run the native backend and report phases on the calling thread.
pub fn try_native_with_progress(
    config: &veliqo_domain::optimization::OptimizeConfig,
    cancel: &veliqo_domain::optimization::CancellationToken,
    progress: &mut impl veliqo_domain::progress::ProgressSink,
) -> Option<io::Result<veliqo_domain::report::RunReport>> {
    if let Err(error) = config.validate() {
        return Some(Err(error));
    }
    #[cfg(target_os = "macos")]
    {
        if config.paths.is_empty()
            || !config
                .paths
                .iter()
                .all(|path| validate_apfs_path(path).is_ok())
        {
            return None;
        }
        // Use a run-local pool even when no thread count was requested. The
        // same pressure signals that limit portable hashing also limit APFS
        // scanning, hashing and compression. A requested count is a ceiling.
        let Some(root) = config.paths.first() else {
            return Some(Err(io::Error::new(io::ErrorKind::InvalidInput, "no root")));
        };
        let snapshot = resources::sample(root);
        let threads =
            veliqo_core::portable::adaptive_workers(config.threads, &snapshot, usize::MAX);
        let pool = match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
            Ok(pool) => pool,
            Err(error) => return Some(Err(io::Error::other(error))),
        };
        Some(macos::run(config, cancel, &pool, progress))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (config, cancel, progress);
        None
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
