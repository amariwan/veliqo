//! Compare read-only APFS codec forecasts with observed per-file allocation.
//! Run with: cargo run --release --locked -p veliqo --example bench_forecast
#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
fn run() -> std::io::Result<()> {
    use serde_json::json;
    use std::{fs, io, os::unix::fs::MetadataExt};
    use veliqo::{
        CancellationToken, OptimizeConfig, Optimizer,
        apfs::compress::predict_allocation,
        policy::calibration::{Calibration, Metric, Outcome, Scope},
    };

    let scratch = sandbox::Sandbox::new()?;
    let scope = Scope {
        filesystem: "APFS disposable fixture".into(),
        operation: "auto compression, generated documents".into(),
        metric: Metric::FileAllocation,
    };
    let mut calibration = Calibration::new(scope.clone());
    let mut samples = Vec::new();
    for seed in 1..=6_u64 {
        let directory = scratch.path().join(format!("case-{seed}"));
        fs::create_dir(&directory)?;
        let path = directory.join("document.txt");
        let mut state = seed | 1;
        let words = ["native ", "storage ", "document ", "filesystem ", "access "];
        let mut data = Vec::new();
        while data.len() < 2 * 1024 * 1024 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if data.len() % 65536 < (seed as usize * 1024) {
                data.push(state as u8);
            } else {
                data.extend_from_slice(words[(state % words.len() as u64) as usize].as_bytes());
            }
        }
        fs::write(&path, &data)?;
        fs::File::open(&path)?.sync_all()?;
        let before = fs::metadata(&path)?.blocks().saturating_mul(512);
        let forecast = predict_allocation(&fs::File::open(&path)?, 10.0)?;
        let config = OptimizeConfig {
            paths: vec![directory],
            dedupe: false,
            min_size: 1,
            use_cache: false,
            ..Default::default()
        };
        let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        if fs::read(&path)? != data {
            return Err(io::Error::other("content changed"));
        }
        let after = fs::metadata(&path)?.blocks().saturating_mul(512);
        let predicted = forecast.map(|f| f.predicted_savings_bytes);
        calibration.record(
            &scope,
            predicted.unwrap_or(0),
            if predicted.is_some() {
                Outcome::FileAllocation { before, after }
            } else {
                Outcome::Unknown
            },
        );
        samples.push(json!({
            "seed": seed, "before_allocated": before, "after_allocated": after,
            "predicted_savings": predicted, "observed_file_allocation_delta": before.saturating_sub(after),
            "compressed_files": report.actions.compressed_files
        }));
    }
    let next = calibration.forecast(1024 * 1024);
    println!(
        "{}",
        json!({
            "metric": "per-file allocation, not attributed physical reclamation",
            "samples": samples,
            "example_next_forecast": {
                "predicted_bytes": next.predicted_bytes, "lower_bound_bytes": next.lower_bound_bytes,
                "uncertainty_percent": next.uncertainty_percent,
                "paired_samples": next.paired_samples, "missing_samples": next.missing_samples
            }
        })
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--isolated-child")) {
        if std::env::var_os("HOME") != std::env::var_os("VELIQO_BENCH_HOME") {
            return Err(std::io::Error::other("isolated home required"));
        }
        return run();
    }
    let scratch = sandbox::Sandbox::new()?;
    let home = scratch.path().join("home");
    std::fs::create_dir(&home)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg("--isolated-child")
        .env("HOME", &home)
        .env("VELIQO_BENCH_HOME", &home)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "forecast benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and an APFS temporary directory.");
}
