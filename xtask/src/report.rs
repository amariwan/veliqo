use crate::{Result, publication, util::*};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

fn mutation_outcomes_valid(bytes: &[u8], expected_file: &str) -> bool {
    let Ok(outcomes) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let Some(scenarios) = outcomes["outcomes"].as_array() else {
        return false;
    };
    let Some(total) = outcomes["total_mutants"].as_u64() else {
        return false;
    };
    total > 0
        && scenarios.len() as u64 == total + 1
        && outcomes["caught"].as_u64().unwrap_or(0) + outcomes["unviable"].as_u64().unwrap_or(0)
            == total
        && outcomes["missed"] == 0
        && outcomes["timeout"] == 0
        && scenarios[0]["scenario"] == "Baseline"
        && scenarios[0]["summary"] == "Success"
        && scenarios[1..].iter().all(|scenario| {
            matches!(
                scenario["summary"].as_str(),
                Some("CaughtMutant" | "Unviable")
            ) && scenario["scenario"]["Mutant"]["file"] == expected_file
        })
}

fn gate_status(
    gate: &Value,
    digest: &str,
    revision: &str,
    manifest_hash: Option<&str>,
) -> &'static str {
    let Some(path) = gate["result"].as_str() else {
        return match gate["status"].as_str() {
            Some("FAIL") => "FAIL",
            Some("NOT APPLICABLE") => "NOT APPLICABLE",
            _ => "NOT VERIFIED",
        };
    };
    let path = Path::new(path);
    let Ok(document) = json(path) else {
        return "NOT VERIFIED";
    };
    if document.get("results").is_none() {
        return current_gate_status(gate, &document, digest, revision, manifest_hash, path);
    }
    let Some(results) = document["results"].as_array() else {
        return "NOT VERIFIED";
    };
    if document["source_sha256"] != digest || results.len() != 1 {
        return "NOT VERIFIED";
    }
    let result = &results[0];
    if result["name"] != gate["id"]
        || result["source_unchanged"] != true
        || result["source_sha256"] != digest
        || result["revision"] != revision
        || manifest_hash.is_some_and(|hash| result["manifest_sha256"] != hash)
        || gate["argv"].is_null()
        || result["command"] != gate["argv"]
    {
        return "NOT VERIFIED";
    }
    let Some(name) = result["name"].as_str().filter(|n| {
        !n.is_empty()
            && n.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    }) else {
        return "NOT VERIFIED";
    };
    let Some(parent) = path.parent() else {
        return "NOT VERIFIED";
    };
    let Ok((log, _)) = publication::read_at(parent, &format!("{name}.log")) else {
        return "NOT VERIFIED";
    };
    if result["log_sha256"] != sha256(&log) {
        return "NOT VERIFIED";
    }
    if let Some(path) = gate["artifact"].as_str() {
        let Ok(bytes) = std::fs::read(path) else {
            return "NOT VERIFIED";
        };
        if result["artifact"]["path"] != path || result["artifact"]["sha256"] != sha256(&bytes) {
            return "NOT VERIFIED";
        }
        if gate["id"] == "safety-mutants" {
            let Ok(receipt) = serde_json::from_slice::<Value>(&log) else {
                return "NOT VERIFIED";
            };
            if receipt["outcomes_sha256"] != result["artifact"]["sha256"] {
                return "NOT VERIFIED";
            }
        }
        if gate["id"] == "planning-benchmark" {
            let Ok(measurement) = serde_json::from_slice::<Value>(&bytes) else {
                return "NOT VERIFIED";
            };
            if measurement["source_sha256"] != digest
                || measurement["revision"] != revision
                || measurement["source_unchanged"] != true
                || measurement["sample"]["plans_equal"] != true
                || !measurement["results"].as_array().is_some_and(|rows| {
                    rows.len() == 2
                        && rows.iter().all(|row| {
                            row["speedup"]
                                .as_f64()
                                .is_some_and(|n| n.is_finite() && n > 0.0)
                        })
                })
            {
                return "NOT VERIFIED";
            }
        }
        let expected_file = match gate["id"].as_str() {
            Some("mutants-opstate") => Some("crates/domain/src/opstate.rs"),
            Some("mutants-core") => Some("crates/core/src/chunking.rs"),
            _ => None,
        };
        if expected_file.is_some_and(|file| !mutation_outcomes_valid(&bytes, file)) {
            return "NOT VERIFIED";
        }
    }
    if result["status"] == "pass" && result["exit_code"] == 0 {
        "PASS"
    } else {
        "FAIL"
    }
}

/// Current capture format: the record itself is the single result, with
/// an artifacts map instead of a legacy single-artifact field. Binding
/// rules mirror the legacy branch; status vocabulary is verified/failed.
fn current_gate_status(
    gate: &Value,
    document: &Value,
    digest: &str,
    revision: &str,
    manifest_hash: Option<&str>,
    path: &Path,
) -> &'static str {
    if document["source_sha256"] != digest
        || document["name"] != gate["id"]
        || document["source_unchanged"] != true
        || document["revision"] != revision
        || manifest_hash.is_some_and(|hash| document["manifest_sha256"] != hash)
        || gate["argv"].is_null()
        || document["command"] != gate["argv"]
    {
        return "NOT VERIFIED";
    }
    let Some(name) = document["name"].as_str().filter(|n| {
        !n.is_empty()
            && n.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    }) else {
        return "NOT VERIFIED";
    };
    let Some(parent) = path.parent() else {
        return "NOT VERIFIED";
    };
    let Ok((log, _)) = publication::read_at(parent, &format!("{name}.log")) else {
        return "NOT VERIFIED";
    };
    if document["log_sha256"] != sha256(&log) {
        return "NOT VERIFIED";
    }
    let Some(artifacts) = document["artifacts"].as_object() else {
        return "NOT VERIFIED";
    };
    if !crate::trust::required(name)
        .iter()
        .all(|required| artifacts.contains_key(*required))
    {
        return "NOT VERIFIED";
    }
    if let Some(artifact_path) = gate["artifact"].as_str() {
        let Ok(bytes) = std::fs::read(artifact_path) else {
            return "NOT VERIFIED";
        };
        let Some(file_name) = Path::new(artifact_path)
            .file_name()
            .and_then(|v| v.to_str())
        else {
            return "NOT VERIFIED";
        };
        if artifacts.get(file_name) != Some(&json!(sha256(&bytes))) {
            return "NOT VERIFIED";
        }
        if gate["id"] == "planning-benchmark" {
            let Ok(measurement) = serde_json::from_slice::<Value>(&bytes) else {
                return "NOT VERIFIED";
            };
            if measurement["source_sha256"] != digest
                || measurement["revision"] != revision
                || measurement["source_unchanged"] != true
                || measurement["sample"]["plans_equal"] != true
                || !measurement["results"].as_array().is_some_and(|rows| {
                    rows.len() == 2
                        && rows.iter().all(|row| {
                            row["speedup"]
                                .as_f64()
                                .is_some_and(|n| n.is_finite() && n > 0.0)
                        })
                })
            {
                return "NOT VERIFIED";
            }
        }
        let expected_file = match gate["id"].as_str() {
            Some("mutants-opstate") => Some("crates/domain/src/opstate.rs"),
            Some("mutants-core") => Some("crates/core/src/chunking.rs"),
            _ => None,
        };
        if expected_file.is_some_and(|file| !mutation_outcomes_valid(&bytes, file)) {
            return "NOT VERIFIED";
        }
    }
    if document["status"] == "verified" && document["exit_code"] == 0 {
        "PASS"
    } else {
        "FAIL"
    }
}

fn coverage_criterion(gate: &Value, status: &str) -> &'static str {
    if status != "PASS" {
        return "NOT VERIFIED";
    }
    let Some(path) = gate["artifact"].as_str() else {
        return "NOT VERIFIED";
    };
    match json(path)
        .ok()
        .and_then(|report| report["target_met"].as_bool())
    {
        Some(true) => "PASS",
        Some(false) => "FAIL",
        None => "NOT VERIFIED",
    }
}

pub fn generate(args: &[String]) -> Result<()> {
    let snapshot = option(args, "--snapshot").ok_or("report requires --snapshot")?;
    let snapshot_path = Path::new(snapshot);
    publication::verify_snapshot(snapshot_path)?;
    let (manifest_bytes, _) = publication::read_at(snapshot_path, "RELEASE_MANIFEST.json")?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)?;
    let manifest_hash = sha256(&manifest_bytes);
    let bound_manifest = (manifest["schema"] == 2).then_some(manifest_hash.as_str());
    let digest = manifest["source_sha256"]
        .as_str()
        .ok_or("missing source digest")?;
    if option(args, "--expect-digest").is_some_and(|expected| expected != digest) {
        return fail("snapshot digest differs from expected digest");
    }
    let source = json(option(args, "--evidence").map_or_else(
        || snapshot_path.join("release/evidence.json"),
        std::path::PathBuf::from,
    ))?;
    if source["candidate"]["snapshot"] != snapshot {
        return fail("evidence configuration names a different snapshot");
    }
    let revision = manifest["revision"]
        .as_str()
        .ok_or("missing candidate revision")?
        .to_owned();
    let gates = source["gates"].as_array().ok_or("missing gates")?;
    let mut statuses = BTreeMap::new();
    let mut output_gates = Vec::new();
    for gate in gates {
        let id = gate["id"].as_str().ok_or("missing gate id")?;
        if statuses
            .insert(id, gate_status(gate, digest, &revision, bound_manifest))
            .is_some()
        {
            return fail("duplicate gate id");
        }
        let status = statuses[id];
        let evidence = (status == "PASS" || status == "FAIL")
            .then(|| {
                gate["result"]
                    .as_str()
                    .and_then(|path| json(path).ok())
                    .and_then(|document| {
                        document["results"]
                            .as_array()
                            .and_then(|r| r.first())
                            .cloned()
                            .or_else(|| document.get("name").map(|_| document.clone()))
                    })
            })
            .flatten();
        output_gates.push(json!({"id":id,"status":status,"command":gate["command"],"evidence":evidence,
            "scope":gate.get("scope").and_then(Value::as_str).unwrap_or(if status == "PASS" { "Bound to this candidate." } else { "No result bound to this candidate." })}));
    }
    let mut areas = source["areas"].clone();
    let mandatory = source["mandatory_gates"]
        .as_array()
        .ok_or("missing mandatory gates")?;
    let mandatory_status = if mandatory.is_empty() {
        return fail("mandatory gates must not be empty");
    } else if mandatory
        .iter()
        .any(|id| id.as_str().and_then(|id| statuses.get(id)) == Some(&"FAIL"))
    {
        "FAIL"
    } else if mandatory
        .iter()
        .all(|id| id.as_str().and_then(|id| statuses.get(id)) == Some(&"PASS"))
    {
        "PASS"
    } else {
        "NOT VERIFIED"
    };
    for area in areas.as_array_mut().ok_or("missing areas")? {
        for item in area["items"].as_array_mut().ok_or("missing criteria")? {
            if item["id"] == "FA-1" {
                item["status"] = json!(mandatory_status);
            } else if let Some(id) = item["gate"].as_str() {
                let status = statuses.get(id).ok_or("unknown gate in criteria")?;
                let status = if item["id"] == "AQ-6" {
                    let gate = gates
                        .iter()
                        .find(|gate| gate["id"] == id)
                        .ok_or("missing coverage gate")?;
                    coverage_criterion(gate, status)
                } else {
                    status
                };
                item["status"] = json!(status);
            }
        }
    }
    let (lock, _) = publication::read_at(snapshot_path, "Cargo.lock")?;
    let lock_text = std::str::from_utf8(&lock)?;
    let lock_data: toml::Value = toml::from_str(lock_text)?;
    let dependencies = lock_data
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or("missing locked packages")?
        .iter()
        .map(|package| {
            json!({"name":package.get("name").and_then(toml::Value::as_str),
                "version":package.get("version").and_then(toml::Value::as_str)})
        })
        .collect::<Vec<_>>();
    let candidate = &source["candidate"];
    let mut native_platforms = source["native_platforms"].clone();
    native_platforms["macos-apfs"] = json!(match statuses.get("native-apfs") {
        Some(&"PASS") => "PASS (isolated candidate)",
        Some(&"FAIL") => "FAIL",
        _ => "NOT VERIFIED",
    });
    for platform in ["linux-btrfs", "linux-xfs"] {
        native_platforms[platform] = json!(match statuses.get("linux-native") {
            Some(&"PASS") => "PASS (disposable native filesystem)",
            Some(&"FAIL") => "FAIL",
            _ => "NOT VERIFIED",
        });
    }
    let environment = output_gates
        .iter()
        .find(|gate| gate["id"] == "fmt" && gate["status"] == "PASS")
        .and_then(|gate| gate["evidence"].get("environment"))
        .cloned()
        .unwrap_or(Value::Null);
    let result = json!({
        "schema":1, "candidate":{"name":candidate["name"],"version":candidate["version"],
            "release":candidate["release"],"snapshot":snapshot,"source_sha256":digest,"revision":revision,"revision_note":""},
        "toolchain":environment,"host":{"os":environment["os"],"arch":environment["arch"],"filesystem":environment["filesystem"]},
        "lockfile":{"sha256":sha256(&lock),"packages":dependencies},
        "gates":output_gates,"areas":areas,"native_platforms":native_platforms,
        "security":source["security"],"benchmarks":source["benchmarks"],"artifacts":source["artifacts"],
        "authorization":source["authorization"],"blockers":source["blockers"],
        "external_blockers":source["external_blockers"],"known_limitations":source["known_limitations"],
        "decision":candidate["decision"]
    });
    let readiness = option(args, "--readiness").ok_or("report requires --readiness")?;
    let output = option(args, "--manifest").ok_or("report requires --manifest")?;
    let rendered = crate::readiness::render(&result)?;
    write(output, serde_json::to_string_pretty(&result)? + "\n")?;
    write(readiness, rendered)?;
    println!("Rendered release evidence for {digest} at {revision}");
    Ok(())
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
