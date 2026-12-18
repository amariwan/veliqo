use crate::{Result, util::*};
use serde_json::{Value, json};
use std::path::Path;

const CRITICAL: &[&str] = &[
    "crates/apfs/src/replace.rs",
    "crates/apfs/src/compress.rs",
    "crates/apfs/src/dedupe.rs",
    "crates/apfs/src/sys.rs",
    "crates/apfs/src/recovery.rs",
    "crates/apfs/src/runner.rs",
    "crates/persistence/src/journal.rs",
    "crates/domain/src/opstate.rs",
];

fn classify(entries: &[&Value]) -> Result<Value> {
    if entries.len() != 1 || entries[0]["summary"].get("branches").is_none() {
        return Ok(json!({"status":"unmeasured"}));
    }
    let summary = &entries[0]["summary"];
    let branches = &summary["branches"];
    let count = branches["count"].as_u64().ok_or("invalid branch count")?;
    let (metric, status, values) = if count == 0 {
        if summary["regions"]["count"].as_u64().unwrap_or(0) == 0 {
            return Ok(
                json!({"status":"unmeasured","reason":"LLVM reported no instrumented branches"}),
            );
        }
        ("regions", "measured_regions", &summary["regions"])
    } else {
        ("branches", "measured", branches)
    };
    let mut result = json!({"status":status,"metric":metric});
    if metric == "regions" {
        result["reason"] =
            json!("LLVM reported no instrumented branches; region coverage is reported instead");
    }
    for (key, value) in values.as_object().ok_or("invalid coverage summary")? {
        result[key] = value.clone();
    }
    Ok(result)
}

fn report(value: &Value) -> Result<Value> {
    let mut files = Vec::new();
    for data in value["data"].as_array().ok_or("invalid coverage data")? {
        files.extend(data["files"].as_array().ok_or("invalid coverage files")?);
    }
    let mut results = serde_json::Map::new();
    let mut complete = true;
    for name in CRITICAL {
        let suffix = format!("/{name}");
        let matches: Vec<_> = files
            .iter()
            .copied()
            .filter(|file| {
                file["filename"]
                    .as_str()
                    .is_some_and(|p| p.replace('\\', "/").ends_with(&suffix))
            })
            .collect();
        let entry = classify(&matches)?;
        let count = entry["count"].as_u64().unwrap_or(0);
        complete &= matches!(
            entry["status"].as_str(),
            Some("measured" | "measured_regions")
        ) && count > 0
            && entry["covered"].as_u64() == Some(count);
        results.insert((*name).into(), entry);
    }
    Ok(
        json!({"schema":1,"target":"100% critical branch coverage (regions where LLVM emits no branches)",
        "target_met":complete,"files":results}),
    )
}

pub fn gate(input: &Path, output: &Path, require_full: bool) -> Result<()> {
    let result = report(&json(input)?)?;
    let rendered = serde_json::to_string_pretty(&result)? + "\n";
    write(output, &rendered)?;
    print!("{rendered}");
    if require_full && result["target_met"] != true {
        return fail("critical coverage target not met");
    }
    Ok(())
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
