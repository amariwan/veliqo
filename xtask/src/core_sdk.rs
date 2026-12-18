use crate::{Result, publication, util::*};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;

fn fingerprint() -> Result<String> {
    let mut hash = Sha256::new();
    for path in publication::names()?.into_iter().filter(|p| {
        p.starts_with("crates/")
            || matches!(
                p.as_str(),
                "Cargo.toml"
                    | "Cargo.lock"
                    | "rust-toolchain.toml"
                    | ".cargo/config.toml"
                    | "xtask/src/core_sdk.rs"
            )
    }) {
        let (bytes, _) = publication::read_at(&root(), &path)?;
        hash.update(path.as_bytes());
        hash.update([0]);
        hash.update(bytes);
        hash.update([0]);
    }
    Ok(hex(&hash.finalize()))
}

fn example(name: &str, variables: &[(&str, String)]) -> Result<String> {
    let mut cmd = Command::new("cargo");
    cmd.args([
        "run",
        "--quiet",
        "--release",
        "--locked",
        "-p",
        "veliqo",
        "--example",
        name,
    ]);
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("VELIQO_BENCH_")) {
        cmd.env_remove(key);
    }
    for (key, value) in variables {
        cmd.env(key, value);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return fail(format!(
            "{name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn median(values: &Value) -> Result<f64> {
    let mut data = values
        .as_array()
        .ok_or("missing samples")?
        .iter()
        .map(|v| {
            v.as_f64()
                .filter(|x| x.is_finite() && *x >= 0.0)
                .ok_or("invalid sample")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if data.is_empty() {
        return fail("empty samples");
    }
    data.sort_by(f64::total_cmp);
    let n = data.len();
    Ok(if n % 2 == 0 {
        (data[n / 2 - 1] + data[n / 2]) / 2.0
    } else {
        data[n / 2]
    })
}

fn rounds(value: &str) -> Result<u32> {
    let n: u32 = value.parse()?;
    if !(1..=31).contains(&n) || n.is_multiple_of(2) {
        return fail("--rounds must be an odd number from 1 to 31");
    }
    Ok(n)
}

fn planning_result(out: &str, size: u64) -> Result<Value> {
    let mut lines = out.lines().filter_map(|s| s.strip_prefix("BENCH_JSON="));
    let line = lines.next().ok_or("missing benchmark JSON")?;
    if lines.next().is_some() {
        return fail("ambiguous benchmark JSON");
    }
    let mut data: Value = serde_json::from_str(line)?;
    if data["plans_equal"] != true || data["last_partial_misses"] != 0 {
        return fail("planning comparison did not validate");
    }
    for kind in ["whole", "partial"] {
        let plain = median(&data[format!("{kind}_plain_ms")])?;
        let cached = median(&data[format!("{kind}_cached_ms")])?;
        if cached <= 0.0 {
            return fail("invalid cached duration");
        }
        data[format!("{kind}_speedup")] = json!(plain / cached);
    }
    data["document_bytes"] = json!(size);
    Ok(data)
}

pub fn run(args: &[String]) -> Result<()> {
    let scale: u64 = option(args, "--scale-files").unwrap_or("0").parse()?;
    let rounds = rounds(option(args, "--rounds").unwrap_or("7"))?;
    let before = fingerprint()?;
    let revision = git_revision()?;
    let mut measurements = Vec::new();
    for size in [8192, 524288, 2097152] {
        let out = example(
            "bench_incremental",
            &[
                ("VELIQO_BENCH_DOC_BYTES", size.to_string()),
                ("VELIQO_BENCH_ROUNDS", rounds.to_string()),
                ("VELIQO_BENCH_JSON", "1".into()),
            ],
        )?;
        measurements.push(planning_result(&out, size)?);
    }
    let out = example(
        "bench_index",
        &[
            ("VELIQO_BENCH_FILES", "4000".into()),
            ("VELIQO_BENCH_DIRS", "400".into()),
        ],
    )?;
    let re = Regex::new(r"equivalent scan: plain ([\d.]+) ms, trusted ([\d.]+) ms, ([\d.]+)x")?;
    let m = re
        .captures(&out)
        .ok_or("missing equivalent scan measurement")?;
    let index = json!({"plain_ms":m[1].parse::<f64>()?,"trusted_ms":m[2].parse::<f64>()?,
        "speedup":m[3].parse::<f64>()?,"files":4000,"directories":400,"rounds":7,"trusted_unchanged_fixture":true});
    let scale_output = if scale > 0 {
        Some(
            example(
                "bench_content_plan",
                &[
                    ("VELIQO_BENCH_SCALE", "1".into()),
                    ("VELIQO_BENCH_FILES", scale.to_string()),
                ],
            )?
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    if before != fingerprint()? || revision != git_revision()? {
        return fail("source changed during measurement");
    }
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let result = json!({"schema":1,"measured_at_utc":crate::release::utc(),
        "base_revision":revision,"source_revision":revision,"core_sdk_source_sha256":before,"source_sha256":before,
        "source_scope":"crates, manifests, toolchain and Rust measurement tool",
        "rustc":text("rustc",&["--version"])?.trim(),"os":text("uname",&["-srm"])?.trim(),
        "architecture":std::env::consts::ARCH,"logical_cpus":cpus,
        "planning":measurements,"incremental_planning":measurements,"discovery":index,"scale_output":scale_output,
        "limits":["Planning uses simulated cold time and unshared extent layout.",
            "Discovery trusts an immutable fixture; live SDK refresh reconciles the tree.",
            "Measurements do not establish hardware baseline or universal speedups."]});
    let rendered = serde_json::to_string_pretty(&result)? + "\n";
    if let Some(path) = option(args, "--output") {
        write(path, &rendered)?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "core_sdk_tests.rs"]
mod tests;
