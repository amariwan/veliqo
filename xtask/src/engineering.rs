use crate::{Result, publication, util::*};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

fn cargo(args: &[&str]) -> Result<()> {
    run("cargo", args)
}

pub fn ci(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("all") {
        "architecture" => architecture()?,
        "all" => {
            publication::run(&[])?;
            architecture()?;
            verify(&[])?;
            security(&[])?;
            deps(&["check".into()])?;
            deps(&["unused".into()])?;
            crate::agents::run(&["check".into()])?;
            crate::docs::run(&["check".into()])?;
        }
        other => return fail(format!("unknown CI target: {other}")),
    }
    Ok(())
}

pub fn verify(args: &[String]) -> Result<()> {
    if let Some((command, rest)) = args.split_first() {
        return crate::verification::run(command, rest);
    }
    cargo(&["fmt", "--all", "--", "--check"])?;
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])?;
    crate::verification::run(
        "isolated",
        &["cargo", "test", "--workspace", "--all-features", "--locked"].map(str::to_owned),
    )?;
    cargo(&["test", "--workspace", "--all-features", "--doc", "--locked"])?;
    cargo(&["build", "--workspace", "--release", "--locked"])
}

const LAYERS: &[(&str, &[&str])] = &[
    ("veliqo-domain", &[]),
    ("veliqo-policy", &["veliqo-domain"]),
    ("veliqo-persistence", &["veliqo-domain"]),
    ("veliqo-core", &["veliqo-domain", "veliqo-policy"]),
    (
        "veliqo-engine",
        &["veliqo-core", "veliqo-domain", "veliqo-policy"],
    ),
    (
        "veliqo-apfs",
        &["veliqo-domain", "veliqo-persistence", "veliqo-policy"],
    ),
    (
        "veliqo-system",
        &[
            "veliqo-apfs",
            "veliqo-core",
            "veliqo-domain",
            "veliqo-persistence",
            "veliqo-policy",
        ],
    ),
    (
        "veliqo",
        &[
            "veliqo-apfs",
            "veliqo-core",
            "veliqo-domain",
            "veliqo-engine",
            "veliqo-persistence",
            "veliqo-policy",
            "veliqo-system",
        ],
    ),
    ("veliqo-cli", &["veliqo"]),
    ("xtask", &[]),
];

pub fn architecture() -> Result<()> {
    let meta = metadata()?;
    let members: BTreeSet<_> = meta["workspace_members"]
        .as_array()
        .ok_or("missing workspace members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let packages: Vec<_> = meta["packages"]
        .as_array()
        .ok_or("missing packages")?
        .iter()
        .filter(|p| p["id"].as_str().is_some_and(|id| members.contains(id)))
        .collect();
    let names: BTreeSet<_> = packages.iter().filter_map(|p| p["name"].as_str()).collect();
    let mut violations = Vec::new();
    for package in &packages {
        let name = package["name"].as_str().ok_or("missing package name")?;
        let Some((_, allowed)) = LAYERS.iter().find(|(n, _)| *n == name) else {
            violations.push(format!("unknown workspace member {name}"));
            continue;
        };
        for dep in package["dependencies"]
            .as_array()
            .ok_or("missing dependencies")?
        {
            let target = dep["name"].as_str().ok_or("missing dependency name")?;
            if dep["kind"].is_null() && names.contains(target) && !allowed.contains(&target) {
                violations.push(format!("{name} cannot depend on {target}"));
            }
        }
    }
    // The permitted graph is acyclic by construction; any cycle must violate a layer.
    if !violations.is_empty() {
        return fail(violations.join("; "));
    }
    let (files, inline) = check_test_layout(Path::new("."))?;
    if !inline.is_empty() {
        return fail(inline.join("; "));
    }
    println!(
        "Architecture: {} workspace members checked, {files} Rust files co-locate their tests",
        packages.len()
    );
    Ok(())
}

/// Directories that hold generated or vendored output, never authored sources.
fn ignored_directory(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "node_modules" | "graphify-out" | "reference"
        )
}

fn rust_files(root: &Path, directory: &Path, files: &mut Vec<std::path::PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type()?.is_dir() {
            if !ignored_directory(&name) {
                rust_files(root, &path, files)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path.strip_prefix(root).unwrap_or(&path).to_owned());
        }
    }
    Ok(())
}

/// A path that is itself test-only: integration tests and extracted unit test
/// files may contain nested modules without being production sources.
fn test_only_path(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "tests")
        || path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.ends_with("_tests") || stem == "tests")
}

/// Line and module name of every inline `#[cfg(test)] mod ... { ... }` block.
fn inline_test_modules(source: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let attribute = line.trim();
        if !(attribute.starts_with("#[cfg(") && attribute.contains("test")) {
            continue;
        }
        // The attribute may share its line with the module declaration.
        let mut declaration = attribute
            .split_once(']')
            .map(|(_, rest)| rest.trim().to_owned())
            .filter(|rest| !rest.is_empty());
        let mut next = index + 1;
        while declaration.is_none() && next < lines.len() {
            let candidate = lines[next].trim();
            if candidate.is_empty() || candidate.starts_with("//") || candidate.starts_with("#[") {
                next += 1;
                continue;
            }
            declaration = Some(candidate.to_owned());
        }
        let Some(mut declaration) = declaration else {
            continue;
        };
        // The opening brace may sit on the following line.
        if !declaration.contains('{') && !declaration.contains(';') {
            let continuation = lines
                .iter()
                .skip(next + 1)
                .map(|line| line.trim())
                .find(|line| !line.is_empty() && !line.starts_with("//"));
            if let Some(continuation) = continuation.filter(|line| line.starts_with('{')) {
                declaration.push(' ');
                declaration.push_str(continuation);
            }
        }
        if let Some(name) = inline_module_name(&declaration) {
            found.push((index + 1, name.to_owned()));
        }
    }
    found
}

/// The module name when `line` declares an inline module (`mod name {`).
fn inline_module_name(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.starts_with("//") {
        return None;
    }
    let rest = match line.strip_prefix("pub") {
        Some(rest) => {
            let rest = rest.trim_start();
            match rest.strip_prefix('(') {
                Some(grouped) => grouped[grouped.find(')')? + 1..].trim_start(),
                None => rest,
            }
        }
        None => line,
    };
    let declaration = rest.strip_prefix("mod ")?.split("//").next()?.trim();
    if declaration.contains(';') || !declaration.ends_with('{') {
        return None;
    }
    let name = declaration
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .next()?;
    (!name.is_empty()).then_some(name)
}

fn check_test_layout(root: &Path) -> Result<(usize, Vec<String>)> {
    let mut files = Vec::new();
    rust_files(root, root, &mut files)?;
    let mut inline = Vec::new();
    for file in &files {
        if test_only_path(file) {
            continue;
        }
        let source = std::fs::read_to_string(file)?;
        for (line, name) in inline_test_modules(&source) {
            inline.push(format!(
                "{}:{line}: inline test module `{name}`; move it to a sibling `<module>_tests.rs` file",
                file.display()
            ));
        }
    }
    Ok((files.len(), inline))
}

fn version(s: &str) -> Result<(u32, u32, u32)> {
    let mut parts = s.split('.');
    let major = parts.next().ok_or("missing version")?.parse()?;
    let minor = parts.next().unwrap_or("0").parse()?;
    let patch = parts.next().unwrap_or("0").parse()?;
    Ok((major, minor, patch))
}

fn workspaces() -> Vec<&'static str> {
    [".", "fuzz"]
        .into_iter()
        .filter(|p| Path::new(p).join("Cargo.toml").is_file())
        .collect()
}

fn exceptions() -> Result<BTreeMap<String, BTreeSet<String>>> {
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string("dependency-exceptions.toml")?)?;
    let mut exceptions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for section in ["duplicate", "legacy", "msrv_pinned", "outdated"] {
        let mut set = BTreeSet::new();
        if let Some(items) = config.get(section).and_then(toml::Value::as_array) {
            for item in items {
                let name = item
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .ok_or("exception without package")?;
                if !set.insert(name.to_owned())
                    || item
                        .get("reason")
                        .and_then(toml::Value::as_str)
                        .is_none_or(str::is_empty)
                    || item
                        .get("upstream")
                        .and_then(toml::Value::as_str)
                        .is_none_or(str::is_empty)
                {
                    return fail(format!("invalid {section} exception for {name}"));
                }
            }
        }
        exceptions.insert(section.into(), set);
    }
    Ok(exceptions)
}

fn dependency_graph(duplicates_only: bool) -> Result<()> {
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string("dependency-exceptions.toml")?)?;
    let exceptions = exceptions()?;
    let mut used: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut errors = Vec::new();
    let legacy = [
        "winapi",
        "winapi-build",
        "winapi-i686-pc-windows-gnu",
        "winapi-util",
        "winapi-x86_64-pc-windows-gnu",
    ];
    for workspace in workspaces() {
        let raw = Command::new("cargo")
            .current_dir(workspace)
            .args([
                "metadata",
                "--locked",
                "--all-features",
                "--format-version",
                "1",
            ])
            .output()?;
        if !raw.status.success() {
            return fail(String::from_utf8_lossy(&raw.stderr));
        }
        let meta: Value = serde_json::from_slice(&raw.stdout)?;
        let mut versions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let members: BTreeSet<_> = meta["workspace_members"]
            .as_array()
            .ok_or("missing members")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let mut floor = (0, 0, 0);
        for p in meta["packages"].as_array().ok_or("missing packages")? {
            let name = p["name"].as_str().ok_or("missing name")?;
            versions
                .entry(name.into())
                .or_default()
                .insert(p["version"].as_str().ok_or("missing version")?.into());
            if workspace == "."
                && !p["id"].as_str().is_some_and(|id| members.contains(id))
                && let Some(v) = p["rust_version"].as_str()
            {
                floor = floor.max(version(v)?);
            }
        }
        for (name, versions) in &versions {
            for section in [
                if versions.len() > 1 {
                    Some("duplicate")
                } else {
                    None
                },
                if legacy.contains(&name.as_str()) {
                    Some("legacy")
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            {
                used.entry(section).or_default().insert(name.clone());
                if !exceptions[section].contains(name) {
                    errors.push(format!(
                        "{workspace}: undocumented {section} {name} {versions:?}"
                    ));
                }
            }
        }
        if workspace == "." && !duplicates_only {
            let manifest: toml::Value = toml::from_str(&std::fs::read_to_string("Cargo.toml")?)?;
            let declared = version(
                manifest["workspace"]["package"]["rust-version"]
                    .as_str()
                    .ok_or("missing MSRV")?,
            )?;
            let override_v = config
                .get("msrv")
                .and_then(|v| v.get("override"))
                .and_then(toml::Value::as_str);
            if declared < floor
                || (declared != floor && override_v.is_none())
                || override_v.is_some_and(|v| version(v).ok() != Some(declared))
            {
                errors.push(format!("declared MSRV {declared:?}, dependency floor {floor:?}, override {override_v:?}"));
            }
            println!("Declared MSRV {declared:?}; dependency floor {floor:?}");
        }
    }
    for section in ["duplicate", "legacy"] {
        for name in &exceptions[section] {
            if !used.get(section).is_some_and(|s| s.contains(name)) {
                errors.push(format!("stale {section} exception: {name}"));
            }
        }
    }
    if !errors.is_empty() {
        return fail(errors.join("; "));
    }
    Ok(())
}

// Some Cargo subcommands update temporary copies of the lockfile. Run them in
// a writable, disposable workspace even when the source candidate is sealed.
fn tool_workspace() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    for name in publication::names()? {
        if !publication::public(&name)
            || !matches!(
                name.as_str(),
                "Cargo.toml" | "Cargo.lock" | "rust-toolchain.toml" | ".cargo/config.toml"
            ) && !["crates/", "xtask/", "fuzz/"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        let (bytes, _) = publication::read_at(&root(), &name)?;
        let path = dir.path().join(&name);
        std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
        std::fs::write(path, bytes)?;
    }
    Ok(dir)
}

fn freshness() -> Result<()> {
    let exceptions = exceptions()?;
    let workspace = tool_workspace()?;
    // The lockfile covers every target, while the host resolver graph only
    // covers this platform. A macOS-only dev dependency is still a real
    // exception when this check runs on Linux.
    let locked: BTreeSet<String> = std::fs::read_to_string(workspace.path().join("Cargo.lock"))?
        .lines()
        .filter_map(|line| line.strip_prefix("name = "))
        .map(|name| name.trim_matches('"').to_owned())
        .collect();
    let re = regex::Regex::new(
        r"^\s*Unchanged (\S+) v(\S+) \(available: v(\S+), requires Rust ([0-9.]+)\)",
    )?;
    let mut used: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut errors = Vec::new();
    for ws in workspaces() {
        let out = Command::new("cargo")
            .current_dir(workspace.path().join(ws))
            .args(["outdated", "--workspace", "--format", "json"])
            .output()?;
        if !out.status.success() {
            return fail(format!(
                "cargo outdated failed in {ws}: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        for line in std::str::from_utf8(&out.stdout)?
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            let doc: Value = serde_json::from_str(line)?;
            for entry in ["workspace_dependencies", "dependencies"]
                .into_iter()
                .filter_map(|k| doc[k].as_array())
                .flatten()
            {
                let current = entry["project"].as_str().unwrap_or("");
                let latest = entry["latest"].as_str().unwrap_or("");
                if latest.is_empty() || current == latest {
                    continue;
                }
                let name = entry["name"]
                    .as_str()
                    .ok_or("missing outdated package")?
                    .rsplit("->")
                    .next()
                    .unwrap_or("");
                used.entry("outdated").or_default().insert(name.into());
                if !exceptions["outdated"].contains(name) {
                    errors.push(format!("{ws}: {name} {current} -> {latest}"));
                }
            }
        }
        let out = Command::new("cargo")
            .current_dir(workspace.path().join(ws))
            .args(["update", "--dry-run", "--verbose"])
            .output()?;
        if !out.status.success() {
            return fail(format!("cargo update dry run failed in {ws}"));
        }
        for line in String::from_utf8_lossy(&out.stderr).lines() {
            if let Some(c) = re.captures(line) {
                let name = &c[1];
                used.entry("msrv_pinned").or_default().insert(name.into());
                if !exceptions["msrv_pinned"].contains(name) {
                    errors.push(format!(
                        "{ws}: {name} {} -> {} requires Rust {}",
                        &c[2], &c[3], &c[4]
                    ));
                }
            }
        }
    }
    for section in ["outdated", "msrv_pinned"] {
        for name in &exceptions[section] {
            if !used.get(section).is_some_and(|s| s.contains(name)) && !locked.contains(name) {
                errors.push(format!("stale {section} exception: {name}"));
            }
        }
    }
    if errors.is_empty() {
        println!("Dependency freshness and MSRV exceptions verified");
        Ok(())
    } else {
        fail(errors.join("; "))
    }
}

pub fn deps(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("check") {
        "check" => {
            dependency_graph(false)?;
            freshness()
        }
        "duplicates" => dependency_graph(true),
        "unused" => {
            let workspace = tool_workspace()?;
            for ws in workspaces() {
                let status = Command::new("cargo-machete")
                    .arg("--with-metadata")
                    .current_dir(workspace.path().join(ws))
                    .status()?;
                if !status.success() {
                    return fail(format!("cargo machete failed in {ws}"));
                }
            }
            Ok(())
        }
        "upgrade" => {
            // Cargo updates the lockfile under the existing manifest constraints.
            for ws in workspaces() {
                let status = Command::new("cargo")
                    .arg("update")
                    .current_dir(ws)
                    .status()?;
                if !status.success() {
                    return fail(format!("cargo update failed in {ws}"));
                }
            }
            dependency_graph(false)
        }
        other => fail(format!("unknown deps command: {other}")),
    }
}

pub fn security(args: &[String]) -> Result<()> {
    if !args.is_empty() && args != ["check"] {
        return fail("security supports check");
    }
    for ws in workspaces() {
        let status = Command::new("cargo")
            .args(["audit", "--deny", "warnings"])
            .current_dir(ws)
            .status()?;
        if !status.success() {
            return fail(format!("cargo audit failed in {ws}"));
        }
    }
    cargo(&["deny", "check"])
}

pub fn benchmark(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("incremental") {
        "incremental" => cargo(&[
            "run",
            "--release",
            "--locked",
            "-p",
            "veliqo",
            "--example",
            "bench_incremental",
        ]),
        "safety" => cargo(&[
            "bench",
            "-p",
            "veliqo-domain",
            "--bench",
            "safety_kernel",
            "--locked",
        ]),
        "planning" => cargo(&[
            "bench",
            "-p",
            "veliqo-core",
            "--bench",
            "planning",
            "--locked",
        ]),
        other => fail(format!("unknown benchmark: {other}")),
    }
}

#[cfg(test)]
#[path = "engineering_tests.rs"]
mod tests;
