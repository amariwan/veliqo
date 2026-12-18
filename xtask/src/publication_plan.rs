use crate::{Result, publication, util::*};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

enum Node {
    Tree(BTreeMap<String, Node>),
    File(String, Vec<u8>),
}

fn object(kind: &str, data: &[u8], algorithm: &str) -> Result<Vec<u8>> {
    let mut bytes = format!("{kind} {}\0", data.len()).into_bytes();
    bytes.extend_from_slice(data);
    match algorithm {
        "sha1" => Ok(Sha1::digest(bytes).to_vec()),
        "sha256" => Ok(Sha256::digest(bytes).to_vec()),
        _ => fail("unsupported Git object format"),
    }
}

fn insert(
    tree: &mut BTreeMap<String, Node>,
    path: &str,
    mode: String,
    blob: Vec<u8>,
) -> Result<()> {
    if let Some((head, tail)) = path.split_once('/') {
        let node = tree
            .entry(head.to_owned())
            .or_insert_with(|| Node::Tree(BTreeMap::new()));
        match node {
            Node::Tree(children) => insert(children, tail, mode, blob),
            Node::File(..) => fail("file and directory conflict"),
        }
    } else if tree
        .insert(path.to_owned(), Node::File(mode, blob))
        .is_some()
    {
        fail("duplicate tree path")
    } else {
        Ok(())
    }
}

fn tree_digest(tree: &BTreeMap<String, Node>, algorithm: &str) -> Result<Vec<u8>> {
    let mut entries = Vec::new();
    for (name, node) in tree {
        let (sort, mode, hash) = match node {
            Node::Tree(children) => (
                format!("{name}/"),
                "40000".to_owned(),
                tree_digest(children, algorithm)?,
            ),
            Node::File(mode, hash) => (name.clone(), mode.clone(), hash.clone()),
        };
        let mut data = format!("{mode} {name}\0").into_bytes();
        data.extend_from_slice(&hash);
        entries.push((sort, data));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    object(
        "tree",
        &entries
            .into_iter()
            .flat_map(|(_, data)| data)
            .collect::<Vec<_>>(),
        algorithm,
    )
}

fn plan() -> Result<Value> {
    let algorithm = text("git", &["rev-parse", "--show-object-format"])?;
    let algorithm = algorithm.trim();
    let (files, excluded) = publication::collect()?;
    let mut tree = BTreeMap::new();
    let mut records = Vec::new();
    for file in files {
        let (data, mode) = publication::read_at(&root(), &file.path)?;
        if sha256(&data) != file.sha256 || format!("{mode:o}") != file.mode {
            return fail("source changed during publication planning");
        }
        let blob = object("blob", &data, algorithm)?;
        insert(&mut tree, &file.path, file.mode.clone(), blob)?;
        records.push(
            json!({"path":file.path,"classification":"PUBLIC","bytes":file.bytes,
            "mode":file.mode,"sha256":file.sha256}),
        );
    }
    let digest = hex(&tree_digest(&tree, algorithm)?);
    Ok(
        json!({"schema":1,"release":"v0.0.1","approval":"pending; nothing staged by this tool",
        "git_object_format":algorithm,"proposed_git_tree":digest,"public_file_count":records.len(),
        "public_bytes":records.iter().map(|r| r["bytes"].as_u64().unwrap_or(0)).sum::<u64>(),
        "files":records,"excluded":excluded,"manual_review":[]}),
    )
}

// Scanner output can contain credentials. Retain only the rule and location.
fn scan_tools(plan: &Value) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    for file in plan["files"].as_array().ok_or("missing files")? {
        let name = file["path"].as_str().ok_or("missing path")?;
        let (data, _) = publication::read_at(&root(), name)?;
        if file["sha256"] != sha256(&data) {
            return fail("source changed during scanner preparation");
        }
        write(dir.path().join(name), data)?;
    }
    let mut scans = serde_json::Map::new();
    let tool_dir = root().join(".publication/tools");
    for name in ["gitleaks", "trufflehog"] {
        let binary = tool_dir.join(name);
        if tool_dir.is_symlink() || binary.is_symlink() || !binary.is_file() {
            scans.insert(name.into(), json!({"status":"unavailable"}));
            continue;
        }
        let version = Command::new(&binary)
            .arg(if name == "gitleaks" {
                "version"
            } else {
                "--version"
            })
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.lines().next().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into());
        let args: &[&str] = if name == "gitleaks" {
            &[
                "dir",
                "--no-banner",
                "--redact",
                "--report-format",
                "json",
                "--report-path",
                "-",
                ".",
            ]
        } else {
            &[
                "filesystem",
                "--no-verification",
                "--no-update",
                "--json",
                "--fail",
                ".",
            ]
        };
        let Ok(output) = Command::new(&binary)
            .current_dir(dir.path())
            .args(args)
            .output()
        else {
            scans.insert(name.into(), json!({"status":"error"}));
            continue;
        };
        let parsed: std::result::Result<Vec<Value>, _> = if name == "gitleaks" {
            serde_json::from_slice::<Vec<Value>>(&output.stdout)
        } else {
            output
                .stdout
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
                .map(serde_json::from_slice::<Value>)
                .collect()
        };
        let code = output.status.code().unwrap_or(1);
        let Ok(rows) = parsed else {
            scans.insert(name.into(), json!({"status":"error","exit_code":code}));
            continue;
        };
        let findings: Vec<_> = rows
            .iter()
            .map(|row| {
                let (path, rule, line) = if name == "gitleaks" {
                    (
                        row["File"].as_str().unwrap_or(""),
                        row["RuleID"].as_str().unwrap_or("unknown"),
                        row["StartLine"].as_u64(),
                    )
                } else {
                    (
                        row["SourceMetadata"]["Data"]["Filesystem"]["file"]
                            .as_str()
                            .unwrap_or(""),
                        row["DetectorName"].as_str().unwrap_or("unknown"),
                        None,
                    )
                };
                let path = path
                    .strip_prefix(&format!("{}/", dir.path().display()))
                    .unwrap_or(path);
                if let Some(line) = line {
                    json!({"path":path,"rule":rule,"line":line})
                } else {
                    json!({"path":path,"rule":rule})
                }
            })
            .collect();
        let status = if !findings.is_empty() {
            "findings"
        } else if code == 0 {
            "pass"
        } else {
            "error"
        };
        scans.insert(
            name.into(),
            json!({"status":status,"exit_code":code,"version":version,"findings":findings}),
        );
    }
    Ok(Value::Object(scans))
}

pub fn run(args: &[String]) -> Result<()> {
    if has(args, "--stage") {
        let approved = option(args, "--approved-tree").ok_or("stage requires --approved-tree")?;
        let manifest =
            json(option(args, "--manifest").unwrap_or(".publication/publication-manifest.json"))?;
        let current = plan()?;
        if manifest["proposed_git_tree"] != approved
            || current["proposed_git_tree"] != approved
            || manifest["files"] != current["files"]
        {
            return fail("approved publication tree differs from the current source");
        }
        let files = current["files"].as_array().ok_or("missing files")?;
        let paths: Vec<_> = files.iter().filter_map(|f| f["path"].as_str()).collect();
        let index = output("git", &["ls-files", "-z"])?;
        for name in index.stdout.split(|b| *b == 0).filter(|b| !b.is_empty()) {
            let name = std::str::from_utf8(name)?;
            if !paths.contains(&name) {
                return fail(format!(
                    "index contains unapproved path {name}; prepare a separate checkout"
                ));
            }
        }
        let status = Command::new("git")
            .args(["add", "--"])
            .args(&paths)
            .status()?;
        forward_status(status)?;
        let actual = text("git", &["write-tree"])?;
        if actual.trim() != approved {
            return fail("staged tree differs from approved tree");
        }
        println!(
            "Staged {} approved files for tree {approved}; no commit created",
            paths.len()
        );
        Ok(())
    } else {
        let mut result = plan()?;
        result["secret_scans"] = if has(args, "--scan-tools") {
            scan_tools(&result)?
        } else {
            json!({"status":"not run"})
        };
        let dest = option(args, "--output").unwrap_or(".publication/publication-manifest.json");
        if Path::new(dest).parent().is_some_and(|p| p.is_symlink()) {
            return fail("symbolic output directory");
        }
        write(dest, serde_json::to_string_pretty(&result)? + "\n")?;
        println!(
            "Publication plan: {dest}; tree {}",
            result["proposed_git_tree"]
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "publication_plan_tests.rs"]
mod tests;
