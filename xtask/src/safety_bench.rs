//! Safety kernel benchmark harness. Runs the executable produced by
//! `cargo bench --no-run` and records paired overhead statistics.

use crate::{Result, util::*};
use regex::Regex;
use serde_json::{Value, json};
use std::fs;
use std::process::Command;

const PROCESSES: usize = 20;
const PAIRS: usize = 24;
const ITERATIONS: u32 = 64;
const BLOCKS: usize = 5;
const BLOCK_LENGTH: usize = 4;
const RESAMPLES: usize = 20_000;

fn logical_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get())
}

#[cfg(unix)]
fn load_average() -> [f64; 3] {
    let mut loads = [0.0; 3];
    // SAFETY: getloadavg writes at most nelem values into the given array.
    let written = unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
    if written < 1 { [0.0; 3] } else { loads }
}

#[cfg(not(unix))]
fn load_average() -> [f64; 3] {
    // getloadavg is Unix-only; JSON renders NaN as null.
    [f64::NAN; 3]
}

fn command(name: &str, args: &[&str]) -> String {
    Command::new(name)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|| "unavailable".to_owned())
}

fn power() -> String {
    let battery = command("pmset", &["-g", "batt"]);
    let pattern = Regex::new(r"Now drawing from '([^']+)'").expect("valid pattern");
    pattern
        .captures(&battery)
        .and_then(|captures| captures.get(1))
        .map_or_else(
            || "unavailable".to_owned(),
            |source| source.as_str().to_owned(),
        )
}

fn environment() -> Value {
    let frequency = command("sysctl", &["-n", "hw.cpufrequency"]);
    json!({
        "load_average": load_average(),
        "power": power(),
        "thermal": command("pmset", &["-g", "therm"]),
        "frequency": if frequency.is_empty() { "unavailable".to_owned() } else { frequency },
    })
}

fn validate_environment(environment: &Value) -> Result<()> {
    let load = environment["load_average"][0].as_f64().unwrap_or(f64::MAX);
    let thermal = environment["thermal"].as_str().unwrap_or_default();
    if !cfg!(target_os = "macos")
        || environment["power"] != json!("AC Power")
        || !thermal.contains("No thermal warning level has been recorded")
        || !thermal.contains("No performance warning level has been recorded")
        || load > logical_cpus() as f64 * 0.9
    {
        return fail(
            "benchmark requires macOS on AC, no thermal warnings, and load below 90% of logical CPUs",
        );
    }
    Ok(())
}

fn quantile(values: &[f64], q: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let position = (sorted.len() - 1) as f64 * q;
    let lower = position.floor();
    let upper = position.ceil();
    sorted[lower as usize] + (sorted[upper as usize] - sorted[lower as usize]) * position.fract()
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn variance(values: &[f64]) -> f64 {
    let mean = mean(values);
    values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (values.len() - 1) as f64
}

fn summary(values: &[f64]) -> Value {
    json!({
        "median": quantile(values, 0.5),
        "p95": quantile(values, 0.95),
        "p99": quantile(values, 0.99),
        "mean": mean(values),
        "variance": variance(values),
    })
}

/// Matches the reference harness generator (xorshift32).
struct Random(u32);

impl Random {
    fn unit(&mut self) -> f64 {
        let mut state = self.0;
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        self.0 = state;
        f64::from(state) / 4_294_967_296.0
    }

    fn index(&mut self, length: usize) -> usize {
        (self.unit() * length as f64) as usize
    }
}

fn random_seed() -> u32 {
    use std::io::Read;
    let mut bytes = [0u8; 4];
    if let Ok(mut source) = fs::File::open("/dev/urandom")
        && source.read_exact(&mut bytes).is_ok()
    {
        return u32::from_le_bytes(bytes).max(1);
    }
    // Keeps the harness usable when no random device is available.
    1
}

struct Pair {
    block: u64,
    authorized_first: bool,
    baseline_ns: f64,
    authorized_ns: f64,
}

impl Pair {
    fn overhead_percent(&self) -> f64 {
        100.0 * (self.authorized_ns / self.baseline_ns - 1.0)
    }

    fn json(&self) -> Value {
        json!({
            "block": self.block,
            "authorized_first": self.authorized_first,
            "baseline_ns": self.baseline_ns,
            "authorized_ns": self.authorized_ns,
            "overhead_percent": self.overhead_percent(),
        })
    }
}

fn samples(stdout: &str, pattern: &Regex) -> Result<Vec<Pair>> {
    let pairs: Vec<Pair> = pattern
        .captures_iter(stdout)
        .map(|captures| Pair {
            block: captures[1].parse().unwrap_or(0),
            authorized_first: &captures[2] != "0",
            baseline_ns: captures[3].parse().unwrap_or(0.0),
            authorized_ns: captures[4].parse().unwrap_or(0.0),
        })
        .collect();
    if pairs.len() != PAIRS
        || pairs
            .iter()
            .any(|pair| !(pair.baseline_ns > 0.0 && pair.authorized_ns > 0.0))
    {
        return fail("invalid sample output");
    }
    Ok(pairs)
}

fn frequency_change(before: &Value, after: &Value) -> Result<bool> {
    let (Some(before), Some(after)) = (before.as_str(), after.as_str()) else {
        return Ok(false);
    };
    if before == "unavailable" || after == "unavailable" {
        return Ok(false);
    }
    let before: f64 = before.parse()?;
    let after: f64 = after.parse()?;
    Ok((after / before - 1.0).abs() > 0.05)
}

pub fn run(args: &[String]) -> Result<()> {
    let binary = option(args, "--binary").ok_or("safety-bench requires --binary")?;
    let output = option(args, "--output").ok_or("safety-bench requires --output")?;
    let pattern = Regex::new(r"(?m)^SAFETY_SAMPLE (\d+) (\d+) ([\d.]+) ([\d.]+)$")?;
    let mut runs = Vec::with_capacity(PROCESSES);
    for process in 0..PROCESSES {
        let seed = random_seed();
        let before = environment();
        validate_environment(&before)?;
        let result = Command::new(binary)
            .arg("--test")
            .env("VELIQO_SAFETY_SAMPLE", seed.to_string())
            .output()?;
        if !result.status.success() {
            let stderr = String::from_utf8_lossy(&result.stderr).trim().to_owned();
            return fail(if stderr.is_empty() {
                format!("benchmark process exited with {}", result.status)
            } else {
                stderr
            });
        }
        let pairs = samples(&String::from_utf8_lossy(&result.stdout), &pattern)?;
        let after = environment();
        validate_environment(&after)?;
        if frequency_change(&before["frequency"], &after["frequency"])? {
            return fail("CPU frequency changed by more than 5% during a process");
        }
        eprintln!("completed process {}/{}", process + 1, PROCESSES);
        runs.push((seed, before, after, pairs));
    }
    let pairs: Vec<&Pair> = runs.iter().flat_map(|(_, _, _, pairs)| pairs).collect();
    let baseline: Vec<f64> = pairs.iter().map(|pair| pair.baseline_ns).collect();
    let authorized: Vec<f64> = pairs.iter().map(|pair| pair.authorized_ns).collect();
    let overheads: Vec<f64> = pairs.iter().map(|pair| pair.overhead_percent()).collect();
    let medians: Vec<f64> = runs
        .iter()
        .map(|(_, _, _, pairs)| {
            let overheads: Vec<f64> = pairs.iter().map(Pair::overhead_percent).collect();
            quantile(&overheads, 0.5)
        })
        .collect();
    // Resample independent process medians. Pairs within a process may correlate.
    let mut random = Random(0x7d91_3a45);
    let mut bootstrap = Vec::with_capacity(RESAMPLES);
    let mut block_bootstrap = Vec::with_capacity(RESAMPLES);
    for _ in 0..RESAMPLES {
        let resample: Vec<f64> = (0..medians.len())
            .map(|_| medians[random.index(medians.len())])
            .collect();
        bootstrap.push(quantile(&resample, 0.5));
        // Circular blocks retain short-range dependence between adjacent processes.
        let mut block_sample = Vec::with_capacity(BLOCKS * BLOCK_LENGTH);
        for _ in 0..BLOCKS {
            let start = random.index(medians.len());
            for offset in 0..BLOCK_LENGTH {
                block_sample.push(medians[(start + offset) % medians.len()]);
            }
        }
        block_bootstrap.push(quantile(&block_sample, 0.5));
    }
    let log_ratios: Vec<f64> = pairs
        .iter()
        .map(|pair| (pair.authorized_ns / pair.baseline_ns).ln())
        .collect();
    let interval = [quantile(&bootstrap, 0.025), quantile(&bootstrap, 0.975)];
    let block_interval = [
        quantile(&block_bootstrap, 0.025),
        quantile(&block_bootstrap, 0.975),
    ];
    let report = json!({
        "protocol": "1 MiB BLAKE3, three hashes per path, certificate verification and execution included; issuance excluded",
        "primary": "median of 20 independent process median paired overhead percentages",
        "warmup": "8 rounds of 8 iterations per path",
        "iterations_per_sample": ITERATIONS,
        "interval": "95% percentile bootstrap over process medians, 20000 resamples",
        "sensitivity": "95% circular moving-block bootstrap over process medians, block length 4, 20000 resamples",
        "environment": {
            "platform": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "kernel": command("uname", &["-r"]),
            "cpu": command("sysctl", &["-n", "machdep.cpu.brand_string"]),
            "logical_cpus": logical_cpus(),
            "controls": "AC, no reported thermal warnings, load <= 90% of logical CPUs; reject >5% frequency change when readable",
        },
        "statistics": {
            "baseline_ns": summary(&baseline),
            "authorized_ns": summary(&authorized),
            "paired_overhead_percent": summary(&overheads),
            "process_median_overhead_percent": quantile(&medians, 0.5),
            "confidence_interval_percent": interval,
            "block_confidence_interval_percent": block_interval,
            "paired_log_ratio_cohen_dz": mean(&log_ratios) / variance(&log_ratios).sqrt(),
            "upper_bound_below_one_percent": interval[1].max(block_interval[1]) < 1.0,
        },
        "runs": runs.iter().map(|(seed, before, after, pairs)| json!({
            "seed": seed,
            "before": before,
            "after": after,
            "pairs": pairs.iter().map(Pair::json).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    write(output, serde_json::to_string_pretty(&report)? + "\n")?;
    println!("{}", serde_json::to_string_pretty(&report["statistics"])?);
    Ok(())
}

#[cfg(test)]
#[path = "safety_bench_tests.rs"]
mod tests;
