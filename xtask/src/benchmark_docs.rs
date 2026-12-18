use crate::{Result, util::*};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn captures<'a>(pattern: &str, input: &'a str) -> Result<Vec<&'a str>> {
    let re = Regex::new(pattern)?;
    let found = re
        .captures(input)
        .ok_or_else(|| format!("unrecognized benchmark output: {pattern}"))?;
    Ok((1..found.len())
        .map(|i| found.get(i).map_or("", |v| v.as_str()))
        .collect())
}

fn hashes(sources: &[&str]) -> Result<BTreeMap<String, String>> {
    sources
        .iter()
        .map(|&p| Ok((p.to_owned(), sha256(&std::fs::read(p)?))))
        .collect()
}

fn info() -> Result<Value> {
    let date = text("date", &["-u", "+%Y-%m-%dT%H:%M:%S+00:00"])?;
    let (hardware, os, filesystem) = if cfg!(target_os = "macos") {
        let cpu = text("sysctl", &["-n", "machdep.cpu.brand_string"])?;
        let ram: u64 = text("sysctl", &["-n", "hw.memsize"])?.trim().parse()?;
        let n: u64 = text("sysctl", &["-n", "hw.logicalcpu"])?.trim().parse()?;
        let os = format!("macOS {}", text("sw_vers", &["-productVersion"])?.trim());
        let fs = text("df", &["-P", &std::env::temp_dir().to_string_lossy()])
            .ok()
            .and_then(|v| {
                v.lines()
                    .last()
                    .and_then(|s| s.split_whitespace().next())
                    .map(str::to_owned)
            })
            .and_then(|device| text("diskutil", &["info", &device]).ok())
            .and_then(|v| {
                v.lines()
                    .find(|l| l.contains("File System Personality:"))
                    .map(str::to_owned)
            })
            .map_or_else(
                || "unknown".into(),
                |l| l.split(':').nth(1).unwrap_or("").trim().to_lowercase(),
            );
        (
            format!(
                "{}, {n} logical CPUs, {} GiB RAM",
                cpu.trim(),
                ram / (1 << 30)
            ),
            os,
            fs,
        )
    } else {
        let n = std::thread::available_parallelism().map_or(1, usize::from);
        (
            format!("{}, {n} logical CPUs", std::env::consts::ARCH),
            text("uname", &["-a"])?.trim().to_owned(),
            "not recorded".into(),
        )
    };
    let overrides: BTreeMap<_, _> = std::env::vars()
        .filter(|(k, _)| k.starts_with("CARGO_PROFILE_RELEASE_"))
        .collect();
    Ok(
        json!({"captured_utc":date.trim(),"hardware":hardware,"os":os,"temporary_filesystem":filesystem,
        "rustc":text("rustc", &["--version"])?.trim(),"release_profile_overrides":overrides}),
    )
}

fn binary(package: &str, example: &str) -> Result<PathBuf> {
    crate::util::run(
        "cargo",
        &[
            "build",
            "--release",
            "--locked",
            "-p",
            package,
            "--example",
            example,
        ],
    )?;
    let meta = metadata()?;
    Ok(Path::new(
        meta["target_directory"]
            .as_str()
            .ok_or("missing target directory")?,
    )
    .join("release/examples")
    .join(format!("{example}{}", std::env::consts::EXE_SUFFIX)))
}

fn resource(binary: &Path) -> Result<Value> {
    let flag = if cfg!(target_os = "macos") {
        "-l"
    } else if cfg!(target_os = "linux") {
        "-v"
    } else {
        return fail("resource capture requires macOS or Linux");
    };
    let output = Command::new("/usr/bin/time")
        .arg(flag)
        .arg(binary)
        .env("LC_ALL", "C")
        .output()?;
    if !output.status.success() {
        return fail(format!(
            "benchmark failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let stdout = String::from_utf8(output.stdout)?.trim().to_owned();
    let stderr = String::from_utf8(output.stderr)?.trim().to_owned();
    let (rss, user, system, wall) = if cfg!(target_os = "macos") {
        let t = captures(r"([\d.]+) real\s+([\d.]+) user\s+([\d.]+) sys", &stderr)?;
        (
            captures(r"(\d+)\s+maximum resident set size", &stderr)?[0].parse::<u64>()?,
            t[1].parse::<f64>()?,
            t[2].parse::<f64>()?,
            Some(t[0].parse::<f64>()?),
        )
    } else {
        (
            captures(r"Maximum resident set size \(kbytes\):\s*(\d+)", &stderr)?[0]
                .parse::<u64>()?
                * 1024,
            captures(r"User time \(seconds\):\s*([\d.]+)", &stderr)?[0].parse::<f64>()?,
            captures(r"System time \(seconds\):\s*([\d.]+)", &stderr)?[0].parse::<f64>()?,
            None,
        )
    };
    Ok(
        json!({"stdout":stdout,"time_stderr":stderr,"max_rss_bytes":rss,
        "user_seconds":user,"system_seconds":system,"wall_seconds":wall}),
    )
}

fn write_doc(name: &str, data: &Value) -> Result<()> {
    let path = format!("docs/benchmarks/{name}.json");
    write(&path, serde_json::to_string_pretty(data)? + "\n")?;
    println!("Captured {path}; regenerate documentation with cargo xtask docs generate");
    Ok(())
}

fn planning_rows(sample: &Value, historical: &Value) -> Result<Vec<Value>> {
    if sample["plans_equal"] != true
        || sample["files"].as_u64() != historical["files"].as_u64()
        || sample["rounds"].as_u64().unwrap_or(0) == 0
    {
        return fail("planning benchmark did not verify the expected workload");
    }
    let median = |key: &str| -> Result<f64> {
        let values = sample[key].as_array().ok_or("missing planning samples")?;
        if values.len() as u64 != sample["rounds"].as_u64().unwrap_or(0) {
            return fail("incomplete planning samples");
        }
        let mut values = values
            .iter()
            .map(|v| {
                v.as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .ok_or("invalid planning sample")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        values.sort_by(f64::total_cmp);
        Ok(values[values.len() / 2])
    };
    let previous = historical["results"]
        .as_array()
        .ok_or("missing historical results")?;
    [("Whole file", "whole"), ("Partial", "partial")]
        .into_iter()
        .map(|(name, kind)| {
            let plain = median(&format!("{kind}_plain_ms"))?;
            let cached = median(&format!("{kind}_cached_ms"))?;
            let baseline = previous
                .iter()
                .find(|row| row["name"] == name)
                .and_then(|row| row["speedup"].as_f64())
                .filter(|n| n.is_finite() && *n > 0.0)
                .ok_or("missing historical planning ratio")?;
            Ok(json!({"name":name,"plain_ms":plain,"cached_ms":cached,
                "speedup":plain / cached,"historical_speedup":baseline}))
        })
        .collect()
}

pub fn planning_evidence(args: &[String]) -> Result<()> {
    let output = option(args, "--output").ok_or("planning-evidence requires --output")?;
    let before = crate::publication::candidate_digest()?;
    let revision = git_revision()?;
    let bin = binary("veliqo", "bench_incremental")?;
    let result = Command::new(bin)
        .env("VELIQO_BENCH_JSON", "1")
        .env("VELIQO_BENCH_ROUNDS", "3")
        .env_remove("VELIQO_BENCH_DOC_BYTES")
        .env_remove("VELIQO_BENCH_COMPARE_BATCH")
        .env_remove("VELIQO_BENCH_PROFILE_CACHED")
        .output()?;
    if !result.status.success() {
        return fail(format!(
            "planning benchmark failed: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let stdout = String::from_utf8(result.stdout)?;
    let sample: Value = serde_json::from_str(
        stdout
            .lines()
            .find_map(|line| line.strip_prefix("BENCH_JSON="))
            .ok_or("missing planning benchmark JSON")?,
    )?;
    let historical = json("docs/metrics/incremental.json")?;
    let rows = planning_rows(&sample, &historical)?;
    let unchanged =
        before == crate::publication::candidate_digest()? && revision == git_revision()?;
    if !unchanged {
        return fail("source changed during planning benchmark");
    }
    let mut evidence = info()?;
    evidence["source_sha256"] = json!(before);
    evidence["revision"] = json!(revision);
    evidence["source_unchanged"] = json!(true);
    evidence["harness_sha256"] = json!(sha256(&std::fs::read(
        "crates/veliqo/examples/bench_incremental.rs"
    )?));
    evidence["historical_summary_sha256"] =
        json!(sha256(&std::fs::read("docs/metrics/incremental.json")?));
    evidence["sample"] = sample;
    evidence["results"] = json!(rows);
    evidence["limitations"] = json!([
        "Synthetic workload. Historical harness and host may differ.",
        "Timing ratios are observations and do not establish a performance guarantee."
    ]);
    write(output, serde_json::to_string_pretty(&evidence)? + "\n")?;
    println!("Measured planning ratios: {output}");
    Ok(())
}

#[cfg(test)]
#[path = "benchmark_docs_planning_tests.rs"]
mod planning_tests;

pub fn run(kind: &str, args: &[String]) -> Result<()> {
    match kind {
        "incremental-docs" => {
            let bin = binary("veliqo", "bench_incremental")?;
            let stdout = text(bin.to_str().ok_or("invalid binary path")?, &[])?;
            let dataset = captures(
                r"dataset: (\d+) files, ([\d.]+) MiB, workers=(\d+)",
                &stdout,
            )?;
            let whole = captures(
                r"whole-file plan: plain=([\d.]+) ms cached=([\d.]+) ms speedup=([\d.]+)x",
                &stdout,
            )?;
            let partial = captures(
                r"partial plan:\s+plain=([\d.]+) ms cached=([\d.]+) ms speedup=([\d.]+)x",
                &stdout,
            )?;
            let mut data = info()?;
            data["files"] = json!(dataset[0].parse::<u64>()?);
            data["mib"] = json!(dataset[1].parse::<f64>()?);
            data["workers"] = json!(dataset[2].parse::<u64>()?);
            data["command"] =
                json!("cargo run --release --locked -p veliqo --example bench_incremental");
            data["source_sha256"] = json!(sha256(&std::fs::read(
                "crates/veliqo/examples/bench_incremental.rs"
            )?));
            data["cargo_lock_sha256"] = json!(sha256(&std::fs::read("Cargo.lock")?));
            data["document_bytes_override"] = json!(std::env::var("VELIQO_BENCH_DOC_BYTES").ok());
            let mut rows = Vec::new();
            for (name, row) in [("Whole file", whole), ("Partial", partial)] {
                rows.push(json!({"name":name,"plain_ms":row[0].parse::<f64>()?,
                    "cached_ms":row[1].parse::<f64>()?,"speedup":row[2].parse::<f64>()?}));
            }
            data["results"] = json!(rows);
            data["stdout"] = json!(stdout.trim());
            write_doc("incremental", &data)
        }
        "telemetry-docs" => {
            let repeat: usize = option(args, "--repeat").unwrap_or("5").parse()?;
            if !(1..=20).contains(&repeat) {
                return fail("--repeat must be between 1 and 20");
            }
            let sources = [
                "xtask/src/benchmark_docs.rs",
                "crates/veliqo/examples/bench_telemetry.rs",
                "crates/persistence/src/index.rs",
                "crates/persistence/src/index/plans.rs",
                "crates/persistence/src/index/plans/merkle.rs",
                "crates/persistence/sql/index/schema/content_merkle.sql",
                "crates/persistence/sql/index/migrations/version_10.sql",
                "crates/persistence/src/index/access.rs",
                "crates/persistence/src/index/access_cache.rs",
                "crates/persistence/src/sql/index.rs",
                "crates/persistence/src/sql/statements.rs",
                "crates/persistence/sql/index/queries/access/update_simple_read.sql",
                "crates/persistence/sql/index/queries/access/update_advancing_read.sql",
                "Cargo.lock",
            ];
            let before = hashes(&sources)?;
            let bin = binary("veliqo", "bench_telemetry")?;
            let runs = (0..repeat)
                .map(|_| resource(&bin))
                .collect::<Result<Vec<_>>>()?;
            if hashes(&sources)? != before {
                return fail("benchmark sources changed");
            }
            let mut data = info()?;
            data["source_sha256"] = json!(before);
            data["command"] =
                json!("cargo run --release --locked -p veliqo --example bench_telemetry");
            data["process"] = runs[0].clone();
            data["repetitions"] = json!(&runs[1..]);
            write_doc("telemetry", &data)
        }
        "adaptive-docs" => {
            let scales = option(args, "--scales")
                .unwrap_or("1000000")
                .split(',')
                .map(str::parse::<u64>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if scales.iter().any(|n| !(128..=1_000_000_000).contains(n)) {
                return fail("invalid scale");
            }
            let sources = [
                "xtask/src/benchmark_docs.rs",
                "crates/persistence/examples/bench_adaptive.rs",
                "crates/core/test_support/sandbox.rs",
                "crates/domain/src/access.rs",
                "crates/persistence/src/index.rs",
                "crates/persistence/src/index/plans.rs",
                "crates/persistence/src/index/plans/merkle.rs",
                "crates/persistence/sql/index/schema/content_merkle.sql",
                "crates/persistence/sql/index/migrations/version_10.sql",
                "crates/persistence/src/index/access.rs",
                "crates/persistence/src/index/access_cache.rs",
                "crates/persistence/src/sql/index.rs",
                "crates/persistence/src/sql/statements.rs",
                "crates/persistence/sql/index/queries/access/update_simple_read.sql",
                "crates/persistence/sql/index/queries/access/update_advancing_read.sql",
                "crates/persistence/Cargo.toml",
                "Cargo.lock",
            ];
            let before = hashes(&sources)?;
            let bin = binary("veliqo-persistence", "bench_adaptive")?;
            let mut cases: Vec<Vec<String>> = [
                ("scan", "separate"),
                ("random", "separate"),
                ("mixed", "separate"),
                ("scan-hot", "separate"),
                ("mixed", "shared"),
            ]
            .into_iter()
            .map(|(w, m)| {
                vec![
                    "1000000".into(),
                    "all".into(),
                    "4".into(),
                    w.into(),
                    m.into(),
                ]
            })
            .collect();
            for mode in ["separate", "shared"] {
                cases.push(vec![
                    "1000000".into(),
                    "tinylfu".into(),
                    "8".into(),
                    "read-update".into(),
                    mode.into(),
                ]);
            }
            for (threads, work) in [("4", "write-advance"), ("1", "write-new")] {
                cases.push(vec![
                    "100000".into(),
                    "tinylfu".into(),
                    threads.into(),
                    work.into(),
                    "separate".into(),
                ]);
            }
            for n in scales {
                cases.push(vec![
                    n.to_string(),
                    "tinylfu".into(),
                    "1".into(),
                    "probe".into(),
                    "separate".into(),
                ]);
            }
            let mut runs = Vec::new();
            for case in cases {
                let start = Instant::now();
                let result = Command::new(&bin).args(&case).output()?;
                if !result.status.success() {
                    return fail(format!("adaptive benchmark failed: {case:?}"));
                }
                runs.push(json!({"arguments":case,"wall_seconds":(start.elapsed().as_secs_f64()*1000.0).round()/1000.0,
                    "stdout":String::from_utf8_lossy(&result.stdout).trim(),
                    "stderr":String::from_utf8_lossy(&result.stderr).trim()}));
            }
            if hashes(&sources)? != before {
                return fail("benchmark sources changed");
            }
            let mut data = info()?;
            data["source_sha256"] = json!(before);
            data["runs"] = json!(runs);
            write_doc("adaptive", &data)
        }
        "micro-docs" => {
            let chunk = resource(&binary("veliqo-core", "bench_chunking")?)?;
            let sql = resource(&binary("veliqo-persistence", "bench_sql")?)?;
            let c = chunk["stdout"].as_str().ok_or("missing chunk output")?;
            let s = sql["stdout"].as_str().ok_or("missing SQL output")?;
            let throughput = captures(
                r"chunking: (\d+) MiB in ([\d.]+)s = ([\d.]+) MiB/s, (\d+) chunks",
                c,
            )?;
            let sizes = captures(r"mean=(\d+) p50=(\d+) p95=(\d+) p99=(\d+)", c)?;
            let insertion = captures(
                r"after a 64 KiB insertion: (\d+) of (\d+) chunk contents still match \(([\d.]+)%\)",
                c,
            )?;
            let reads = captures(
                r"prepare each: ([\d.]+) ns/op \| cached: ([\d.]+) ns/op \| held: ([\d.]+) ns/op",
                s,
            )?;
            let writes = captures(
                r"2048 WAL/FULL writes: individual ([\d.]+) ms \| batches of 512 ([\d.]+) ms \| ([\d.]+)x",
                s,
            )?;
            let state = captures(r"legacy unchanged UPDATE: ([\d.]+) ms", s)?;
            let mut data = info()?;
            data["source_sha256"] = json!(hashes(&[
                "crates/core/examples/bench_chunking.rs",
                "crates/persistence/examples/bench_sql.rs",
                "Cargo.lock"
            ])?);
            data["commands"] = json!([
                "cargo run --release --locked -p veliqo-core --example bench_chunking",
                "cargo run --release --locked -p veliqo-persistence --example bench_sql"
            ]);
            data["chunking"] = json!({"mib":throughput[0].parse::<u64>()?,"seconds":throughput[1].parse::<f64>()?,
                "mib_per_second":throughput[2].parse::<f64>()?,"chunks":throughput[3].parse::<u64>()?,
                "mean_bytes":sizes[0].parse::<u64>()?,"p50_bytes":sizes[1].parse::<u64>()?,
                "p95_bytes":sizes[2].parse::<u64>()?,"p99_bytes":sizes[3].parse::<u64>()?,
                "matching_percent":insertion[2].parse::<f64>()?});
            data["sql"] = json!({"legacy_update_ms":state[0].parse::<f64>()?,"prepare_ns":reads[0].parse::<f64>()?,
                "cached_ns":reads[1].parse::<f64>()?,"held_ns":reads[2].parse::<f64>()?,
                "individual_write_ms":writes[0].parse::<f64>()?,"batch_write_ms":writes[1].parse::<f64>()?});
            data["processes"] = json!({"chunking":chunk,"sql":sql});
            write_doc("micro", &data)
        }
        _ => fail("unknown benchmark documentation target"),
    }
}

#[cfg(test)]
#[path = "benchmark_docs_tests.rs"]
mod tests;
