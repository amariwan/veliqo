use crate::{Result, publication, util::*};
use serde_json::Value;

fn cell(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

pub fn render(doc: &Value) -> Result<String> {
    let candidate = &doc["candidate"];
    let gates = doc["gates"].as_array().ok_or("missing gates")?;
    let mut out = format!(
        "# Veliqo Release Readiness\n\nGenerated from [RELEASE_EVIDENCE.json](RELEASE_EVIDENCE.json).\n\nCandidate: **{}** ({})\n\nSource digest: `{}`\n\nDecision: **{}**\n\n## Verification gates\n\n| Gate | Status | Command | Scope |\n| --- | --- | --- | --- |\n",
        cell(&candidate["version"]),
        cell(&candidate["release"]),
        cell(&candidate["source_sha256"]),
        cell(&doc["decision"])
    );
    for gate in gates {
        out.push_str(&format!(
            "| {} | {} | `{}` | {} |\n",
            cell(&gate["id"]),
            cell(&gate["status"]),
            cell(&gate["command"]),
            cell(&gate["scope"])
        ));
    }
    out.push_str("\n## Acceptance checklist\n\n");
    for area in doc["areas"].as_array().ok_or("missing areas")? {
        out.push_str(&format!(
            "### {}. {}\n\n| Criterion | Status | Evidence or limitation |\n| --- | --- | --- |\n",
            cell(&area["id"]),
            cell(&area["title"])
        ));
        for item in area["items"].as_array().ok_or("missing criteria")? {
            let status = item["status"].as_str().unwrap_or("NOT VERIFIED");
            let detail = if status == "PASS" {
                &item["evidence"]
            } else {
                &item["limitations"]
            };
            out.push_str(&format!(
                "| {}: {} | {} | {} |\n",
                cell(&item["id"]),
                cell(&item["criterion"]),
                status,
                cell(detail)
            ));
        }
        out.push('\n');
    }
    out.push_str("## Release blockers\n\n");
    for b in doc["blockers"].as_array().ok_or("missing blockers")? {
        out.push_str(&format!(
            "- **{}**: {}. {}\n",
            cell(&b["id"]),
            cell(&b["blocker"]),
            cell(&b["resolution"])
        ));
    }
    out.push_str("\n## Limitations\n\n");
    for item in doc["known_limitations"]
        .as_array()
        .ok_or("missing limitations")?
    {
        out.push_str(&format!("- {}\n", cell(item)));
    }
    Ok(out)
}

pub fn run(args: &[String]) -> Result<()> {
    // Generated reports are deliberately outside the sealed source snapshot.
    // The complete reports are checked separately after evidence is generated.
    if has(args, "--check-if-present")
        && !std::path::Path::new("RELEASE_EVIDENCE.json").try_exists()?
        && !std::path::Path::new("RELEASE_READINESS.md").try_exists()?
    {
        println!("Release readiness evidence is not present");
        return Ok(());
    }
    let doc = json("RELEASE_EVIDENCE.json")?;
    if doc["schema"] != 1 {
        return fail("unsupported evidence schema");
    }
    if !has(args, "--check-rendered")
        && doc["candidate"]["source_sha256"] != publication::candidate_digest()?
    {
        return fail("release evidence is stale");
    }
    let rendered = render(&doc)?;
    if has(args, "--check") || has(args, "--check-rendered") || has(args, "--check-if-present") {
        if std::fs::read_to_string("RELEASE_READINESS.md")? != rendered {
            return fail("release readiness document is stale");
        }
    } else {
        write("RELEASE_READINESS.md", rendered)?;
    }
    Ok(())
}
