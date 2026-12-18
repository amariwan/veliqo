use crate::{Result, docs, publication, trust, util::*};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(from, to)?;
    Ok(())
}

fn tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for item in std::fs::read_dir(from)? {
        let item = item?;
        let kind = item.file_type()?;
        let dest = to.join(item.file_name());
        if kind.is_dir() {
            tree(&item.path(), &dest)?;
        } else if kind.is_file() {
            copy(&item.path(), &dest)?;
        } else {
            return fail("unexpected file type in generated documentation");
        }
    }
    Ok(())
}

pub fn build() -> Result<()> {
    let site = root().join("target/docs-site");
    let marker = site.join(".veliqo-generated");
    if site.exists() {
        if !marker.is_file() {
            return fail("refusing to replace unmarked documentation directory");
        }
        std::fs::remove_dir_all(&site)?;
    }
    std::fs::create_dir_all(&site)?;
    std::fs::write(&marker, b"Veliqo generated documentation\n")?;
    let source = site.join("source");
    std::fs::create_dir_all(&source)?;
    let paths = docs::markdown()?;
    let links = Regex::new(r"!?\[[^\]\n]*\]\(([^)\s]+)(?:\s+[^)]*)?\)")?;
    let mut files: BTreeSet<String> = paths.iter().cloned().collect();
    for path in &paths {
        let content = std::fs::read_to_string(path)?;
        for cap in links.captures_iter(&content) {
            let link = cap[1].split('#').next().unwrap_or("");
            if link.is_empty() || link.contains(':') || link.starts_with('/') {
                continue;
            }
            let Some(target) = docs::root_join(
                &Path::new(path)
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(link.replace("%20", " ")),
            ) else {
                continue;
            };
            let name = target.to_string_lossy().into_owned();
            if publication::public(&name) && target.is_file() {
                files.insert(name);
            }
        }
    }
    for name in files {
        let (bytes, _) = publication::read_at(&root(), &name)?;
        write(source.join(&name), bytes)?;
    }
    let security = source.join("SECURITY.md");
    if security.exists() {
        let content = std::fs::read_to_string(&security)?.replace(
            "[private vulnerability reporting form](../../security/advisories/new)",
            "private vulnerability reporting form on the repository's GitHub page",
        );
        write(security, content)?;
    }
    let evidence = std::env::var_os("VELIQO_TRUST_EVIDENCE_DIR").map(PathBuf::from);
    trust::render_at(
        evidence.as_deref(),
        &source.join("trust-results.md"),
        Some(&source.join("trust-assets")),
        &publication::source_digest()?,
        &git_revision()?,
    )?;
    let manifest: toml::Value = toml::from_str(&std::fs::read_to_string("Cargo.toml")?)?;
    let version = manifest["workspace"]["package"]["version"]
        .as_str()
        .ok_or("missing version")?;
    let meta = metadata()?;
    let members: BTreeSet<_> = meta["workspace_members"]
        .as_array()
        .ok_or("missing members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut packages: Vec<_> = meta["packages"]
        .as_array()
        .ok_or("missing packages")?
        .iter()
        .filter(|p| p["id"].as_str().is_some_and(|id| members.contains(id)) && p["name"] != "xtask")
        .collect();
    packages.sort_by_key(|p| p["name"].as_str().unwrap_or(""));
    let mut api = format!(
        "# API reference · {version}\n\nRustdoc pages are built from the same checkout as this site.\n\n"
    );
    for p in &packages {
        if !p["targets"].as_array().into_iter().flatten().any(|t| {
            t["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|v| v == "lib"))
        }) {
            continue;
        }
        let name = p["name"].as_str().ok_or("missing package name")?;
        api.push_str(&format!(
            "- [{name}](api/{}/index.html)\n",
            name.replace('-', "_")
        ));
    }
    write(source.join("api-reference.md"), api)?;
    let title = |name: &str| -> Result<String> {
        let content = std::fs::read_to_string(source.join(name))?;
        Ok(content
            .lines()
            .find_map(|s| s.strip_prefix("# "))
            .unwrap_or(name)
            .replace(['[', ']'], ""))
    };
    let mut summary = format!(
        "# Summary\n\n- [Veliqo {version}](README.md)\n- [API reference](api-reference.md)\n\n# Trust Center\n\n- [Trust Center](TRUST.md)\n- [Verification results](trust-results.md)\n- [Security policy](SECURITY.md)\n"
    );
    for name in paths.iter().filter(|n| n.starts_with("docs/trust/")) {
        summary.push_str(&format!("- [{}]({name})\n", title(name)?));
    }
    summary.push_str("\n# Guides and architecture\n\n");
    for name in paths
        .iter()
        .filter(|n| n.starts_with("docs/") && !n.starts_with("docs/trust/"))
    {
        summary.push_str(&format!("- [{}]({name})\n", title(name)?));
    }
    summary.push_str("\n# Crates\n\n");
    for p in &packages {
        let name = p["name"].as_str().ok_or("missing name")?;
        let manifest = Path::new(p["manifest_path"].as_str().ok_or("missing manifest")?);
        let dir = manifest
            .parent()
            .ok_or("invalid manifest")?
            .strip_prefix(root())?;
        let readme = dir.join("README.md");
        if !source.join(&readme).is_file() {
            continue;
        }
        summary.push_str(&format!("- [{name}]({})\n", readme.display()));
        let prefix = format!("{}/docs/", dir.display());
        for path in paths.iter().filter(|n| n.starts_with(&prefix)) {
            summary.push_str(&format!("  - [{}]({path})\n", title(path)?));
        }
    }
    summary.push_str("\n# Project\n\n");
    for name in ["CONTRIBUTING.md", "INVARIANTS.md", "RELEASE_READINESS.md"] {
        if source.join(name).is_file() {
            summary.push_str(&format!("- [{}]({name})\n", title(name)?));
        }
    }
    write(source.join("SUMMARY.md"), summary)?;
    let assets = site.join("assets");
    copy(
        Path::new("docs/theme/veliqo.css"),
        &assets.join("veliqo.css"),
    )?;
    write(
        site.join("book.toml"),
        format!(
            "[book]\ntitle = \"Veliqo {version} Documentation\"\nsrc = \"source\"\n\n[build]\nbuild-dir = \"book\"\n\n[output.html]\nadditional-css = [\"assets/veliqo.css\"]\ndefault-theme = \"light\"\npreferred-dark-theme = \"navy\"\n[output.html.search]\nenable = true\n"
        ),
    )?;
    let status = std::process::Command::new("mdbook-mermaid")
        .arg("install")
        .arg(&site)
        .status()
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!(
                    "install mdbook-mermaid (cargo install --locked mdbook-mermaid --version 0.17.1): {error}"
                ),
            )
        })?;
    if !status.success() {
        return fail("mdbook-mermaid install failed");
    }
    let status = std::process::Command::new("mdbook")
        .arg("build")
        .arg(&site)
        .status()?;
    if !status.success() {
        return fail("mdbook build failed");
    }
    let book = site.join("book");
    let handler = "// Fix back button cache problem\nwindow.onunload = function() { };\n";
    let guarded = "// Fix back button cache problem where unload is permitted\nif (!(document.permissionsPolicy || document.featurePolicy) ||\n    (document.permissionsPolicy || document.featurePolicy).allowsFeature('unload')) {\n    window.onunload = function() { };\n}\n";
    for entry in std::fs::read_dir(&book)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|v| v.to_str()).unwrap_or("");
        if !name.starts_with("book-") || !name.ends_with(".js") {
            continue;
        }
        let original = std::fs::read_to_string(&path)?;
        let content = original.replace(handler, guarded);
        if content == original {
            continue;
        }
        let updated = format!("book-{}.js", &sha256(content.as_bytes())[..16]);
        write(book.join(&updated), content)?;
        std::fs::remove_file(&path)?;
        replace_html(&book, name, &updated)?;
    }
    let api_build = site.join("rustdoc-build");
    let status = std::process::Command::new("cargo")
        .args([
            "doc",
            "--workspace",
            "--all-features",
            "--no-deps",
            "--lib",
            "--locked",
            "--target-dir",
        ])
        .arg(&api_build)
        .status()?;
    if !status.success() {
        return fail("rustdoc build failed");
    }
    tree(&api_build.join("doc"), &book.join("api"))?;
    std::fs::remove_dir_all(api_build)?;
    println!("Built {}", book.join("index.html").display());
    Ok(())
}

fn replace_html(dir: &Path, old: &str, new: &str) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            replace_html(&entry.path(), old, new)?;
        } else if entry.path().extension().and_then(|v| v.to_str()) == Some("html") {
            let content = std::fs::read_to_string(entry.path())?;
            if content.contains(old) {
                write(entry.path(), content.replace(old, new))?;
            }
        }
    }
    Ok(())
}
