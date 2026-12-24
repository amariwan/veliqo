//! Compare full discovery with cold, warm and changed tree scans on scratch data.
//! Run with `cargo run --release --locked -p veliqo --example bench_scan_workloads`.

#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

use serde_json::{Value, json};
use std::{fs, io, time::Instant};
use veliqo::{
    core::portable::{self as discovery, Scan},
    persistence::{Change, ChunkIndex, IndexConfig},
    system::{NativeBackend, resources},
};

const FILES: usize = 1000;
const ROUNDS: usize = 7;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn cpu_ns() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // getrusage initializes the supplied structure on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    let nanos = |t: libc::timeval| {
        u64::try_from(t.tv_sec)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::try_from(t.tv_usec).ok()?.checked_mul(1000)?)
    };
    nanos(usage.ru_utime)?.checked_add(nanos(usage.ru_stime)?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn cpu_ns() -> Option<u64> {
    None
}

fn measure(run: impl FnOnce() -> Scan) -> (Scan, Value) {
    let io_before = resources::process_usage().and_then(|u| u.disk_read_bytes);
    let cpu_before = cpu_ns();
    let start = Instant::now();
    let scan = run();
    let wall_ns = start.elapsed().as_nanos();
    let cpu_after = cpu_ns();
    let io_after = resources::process_usage().and_then(|u| u.disk_read_bytes);
    let delta = |a: Option<u64>, b: Option<u64>| b?.checked_sub(a?);
    (
        scan,
        json!({"wall_ns": wall_ns, "cpu_ns": delta(cpu_before, cpu_after),
        "process_disk_read_bytes": delta(io_before, io_after)}),
    )
}

fn assert_equal(a: &Scan, b: &Scan) {
    assert_eq!(a.files, b.files);
    assert_eq!(a.directories, b.directories);
    assert_eq!(a.unreadable, b.unreadable);
    assert_eq!(a.logical_bytes, b.logical_bytes);
}

fn main() -> io::Result<()> {
    let sandbox = sandbox::Sandbox::new()?;
    let root = sandbox.path().join("data");
    fs::create_dir(&root)?;
    let root = fs::canonicalize(root)?;
    let mut paths = Vec::with_capacity(FILES);
    for i in 0..FILES {
        let dir = root.join(format!("d{:02}", i / 50));
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("f{i:04}.txt"));
        fs::write(&path, format!("fixture {i}\n").repeat(128))?;
        paths.push(path);
    }
    let roots = [root];
    let mut samples = Vec::new();
    for round in 0..ROUNDS {
        let index = ChunkIndex::open(
            &IndexConfig::new(sandbox.path().join(format!("{round}.sqlite"))),
            1,
        )?;
        let plain = || discovery::scan(&roots, &[], 0, &NativeBackend, &|| false);
        let cached =
            || discovery::scan_with_tree(&roots, &[], 0, &NativeBackend, &|| false, Some(&index));
        // Alternate the order to reduce systematic cache and scheduling bias.
        let ((baseline, baseline_metrics), (cold, cold_metrics)) = if round % 2 == 0 {
            (measure(plain), measure(cached))
        } else {
            let cold = measure(cached);
            (measure(plain), cold)
        };
        assert_equal(&baseline, &cold);
        // No other process writes this private fixture between scans.
        index.set_tree_trusted(true);
        let (warm, warm_metrics) = measure(cached);
        assert_equal(&baseline, &warm);
        let changed: Vec<_> = paths.iter().skip(round).step_by(100).cloned().collect();
        for path in &changed {
            fs::write(path, format!("changed round {round}\n").repeat(256))?;
        }
        let start = Instant::now();
        let outcome = index.reconcile(
            &changed
                .iter()
                .cloned()
                .map(Change::Modified)
                .collect::<Vec<_>>(),
        )?;
        let reconcile_ns = start.elapsed().as_nanos();
        assert!(!outcome.full_rescan);
        let ((updated, updated_metrics), (fresh, fresh_metrics)) = if round % 2 == 0 {
            (measure(cached), measure(plain))
        } else {
            let fresh = measure(plain);
            (measure(cached), fresh)
        };
        assert_equal(&updated, &fresh);
        samples.push(json!({"round": round, "changed_files": changed.len(),
            "baseline_full": baseline_metrics, "cold_recording": cold_metrics,
            "warm": warm_metrics, "changed": updated_metrics,
            "changed_baseline_full": fresh_metrics, "reconcile_ns": reconcile_ns}));
    }
    println!(
        "{}",
        json!({"files": FILES, "rounds": ROUNDS, "change_fraction": 0.01,
        "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "notes": "Process disk bytes are OS attributed physical reads, not logical bytes; null means unavailable. OS cache is not flushed. Baseline uses the same fixture without a tree.",
        "samples": samples})
    );
    Ok(())
}
