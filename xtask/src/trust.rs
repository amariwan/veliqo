use crate::{Result, publication, util::*};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn required(name: &str) -> &'static [&'static str] {
    match name {
        "coverage" => &["llvm-coverage.json", "critical-branches.json"],
        "benchmark" => &["native-benchmark-data.json"],
        "apfs-volume" => &["apfs-volume-data.json"],
        "release-repro" => &["repro.json"],
        _ => &[],
    }
}

fn file_hash(dir: &Path, name: &str) -> Option<String> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return None;
    }
    publication::read_at(dir, name)
        .ok()
        .map(|(bytes, _)| sha256(&bytes))
}

fn status(item: &Value, dir: &Path, current: &str, revision: &str) -> &'static str {
    if item["source_sha256"] != current || item["revision"] != revision {
        return "stale";
    }
    let Some(name) = item["name"].as_str() else {
        return "unverified";
    };
    let valid_log = file_hash(dir, &format!("{name}.log")).as_deref()
        == item["log_sha256"].as_str()
        && item["log_sha256"].is_string();
    let valid_artifacts = item["artifacts"].as_object().is_some_and(|artifacts| {
        required(name).iter().all(|n| artifacts.contains_key(*n))
            && artifacts
                .iter()
                .all(|(n, hash)| file_hash(dir, n).as_deref() == hash.as_str() && hash.is_string())
    });
    if item["status"] == "verified"
        && item["exit_code"] == 0
        && item["source_unchanged"] == true
        && valid_log
        && valid_artifacts
    {
        "verified"
    } else {
        "unverified"
    }
}

pub fn render_at(
    dir: Option<&Path>,
    destination: &Path,
    assets: Option<&Path>,
    current: &str,
    revision: &str,
) -> Result<()> {
    let mut records = BTreeMap::new();
    if let Some(dir) = dir.filter(|p| p.is_dir()) {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().and_then(|v| v.to_str()) != Some("json") {
                continue;
            }
            let item = json(&path)?;
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            if item["schema"] != 1
                || path.file_stem().and_then(|v| v.to_str()) != Some(name)
                || name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
            {
                continue;
            }
            records.insert(name.to_owned(), item);
        }
    }
    let mut verified = BTreeSet::new();
    let mut hashes = BTreeMap::new();
    let mut native_apfs = false;
    let mut rows = Vec::new();
    for (name, item) in records {
        let dir = dir.ok_or("missing evidence directory")?;
        let state = status(&item, dir, current, revision);
        if state == "verified" {
            verified.insert(name.clone());
            hashes.insert(name.clone(), item["artifacts"].clone());
            native_apfs |= name == "apfs" && item["native_apfs"] == true;
        }
        let scope = item["scope"]
            .as_str()
            .unwrap_or("")
            .replace(['|', '\n', '\r'], " ");
        let mut link = item["run_url"]
            .as_str()
            .filter(|s| s.starts_with("https://") && !s.contains(['\n', '\r', ')']))
            .map(|s| format!("[CI run]({s})"))
            .unwrap_or_else(|| "Local run".into());
        if let Some(assets) = assets {
            let asset_name = assets
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("invalid assets path")?;
            std::fs::create_dir_all(assets)?;
            write(
                assets.join(format!("{name}.json")),
                serde_json::to_string_pretty(&item)? + "\n",
            )?;
            link = format!("[Record]({asset_name}/{name}.json) · {link}");
            let log = format!("{name}.log");
            if file_hash(dir, &log).as_deref() == item["log_sha256"].as_str()
                && item["log_sha256"].is_string()
            {
                let (data, _) = publication::read_at(dir, &log)?;
                write(assets.join(&log), data)?;
                link.push_str(&format!(" · [Log]({asset_name}/{log})"));
            }
        }
        rows.push(format!("| {name} | {scope} | {state} | {link} |"));
    }
    let native = if native_apfs {
        "partially verified"
    } else {
        "unverified"
    };
    let model = |name| {
        if verified.contains(name) {
            "verified"
        } else {
            "unverified"
        }
    };
    let mut out = format!(
        "# Verification results\n\nSource revision: \x60{revision}\x60. Source digest: \x60{current}\x60.\n\nResults describe only the command and platform recorded in the evidence. A passing check does not establish correctness or power loss durability.\n\n## Capabilities\n\n| Capability | Status | Scope |\n| --- | --- | --- |\n| APFS content and metadata | {native} | Native synthetic integration tests |\n| Process crash recovery | {native} | Injected failures and process exits |\n| Payload reservation model | {} | Loom model and tested interleavings only |\n| Operation state proofs | {} | Kani harnesses over production Rust only |\n| Journal recovery model | {} | TLA+ finite crash model only |\n| Power loss durability | unverified | Requires storage hardware testing |\n| Windows file replacement | unsupported | Mutation is disabled |\n\n## Recorded checks\n\n| Check | Scope | Status | Evidence |\n| --- | --- | --- | --- |\n",
        model("loom"),
        model("kani"),
        model("tla")
    );
    if rows.is_empty() {
        out.push_str("| No matching evidence supplied | — | unverified | — |");
    } else {
        out.push_str(&rows.join("\n"));
    }
    if let (Some(dir), Some(assets)) = (dir, assets) {
        let asset_name = assets
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("invalid assets path")?;
        for (check, filename, title) in [
            (
                "coverage",
                "critical-branches.json",
                "Critical branch measurements",
            ),
            (
                "benchmark",
                "native-benchmark-data.json",
                "Raw native benchmark results",
            ),
            (
                "apfs-volume",
                "apfs-volume-data.json",
                "Isolated APFS volume measurements",
            ),
            (
                "release-repro",
                "repro.json",
                "Reproducible build comparison",
            ),
        ] {
            if !verified.contains(check)
                || file_hash(dir, filename).as_deref()
                    != hashes.get(check).and_then(|v| v[filename].as_str())
            {
                continue;
            }
            let data = json(dir.join(filename))?;
            if data.get("source_sha256").is_some_and(|v| v != current) {
                continue;
            }
            write(
                assets.join(filename),
                serde_json::to_string_pretty(&data)? + "\n",
            )?;
            out.push_str(&format!("\n\n[{title}]({asset_name}/{filename})"));
            if check == "coverage" {
                out.push_str(&format!(
                    " · Full branch target met: **{}**.",
                    data["target_met"].as_bool().unwrap_or(false)
                ));
            }
        }
    }
    write(destination, out + "\n")
}

pub fn render(args: &[String]) -> Result<()> {
    let destination = option(args, "--output").ok_or("render requires --output")?;
    let input = option(args, "--input").map(Path::new);
    let assets = option(args, "--assets").map(Path::new);
    render_at(
        input,
        Path::new(destination),
        assets,
        &publication::source_digest()?,
        &git_revision()?,
    )
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod tests;
