use crate::{Result, util::*};
use regex::Regex;
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::Command;

fn repository_url(name: &str, server: &str) -> Result<String> {
    let pattern = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9][A-Za-z0-9_.-]*$")?;
    if server != "https://github.com" || !pattern.is_match(name) {
        return fail("a valid GitHub.com repository is required for distribution");
    }
    Ok(format!("{server}/{name}"))
}

fn repository_name(manifest: &[u8]) -> Result<String> {
    let manifest: toml::Value = toml::from_str(std::str::from_utf8(manifest)?)?;
    let url = manifest
        .get("package")
        .and_then(|package| package.get("repository"))
        .and_then(toml::Value::as_str)
        .ok_or("package has no repository URL")?;
    let name = url
        .strip_prefix("https://github.com/")
        .ok_or("package repository must be on GitHub.com")?;
    repository_url(name, "https://github.com")?;
    Ok(name.to_owned())
}

fn uses_workspace_repository(manifest: &[u8]) -> Result<bool> {
    let source = std::str::from_utf8(manifest)?;
    Ok(Regex::new(r"(?m)^repository\s*\.\s*workspace\s*=\s*true\s*\r?$")?.is_match(source))
}

fn workspace_repository_url(manifest: &[u8]) -> Result<String> {
    let manifest: toml::Value = toml::from_str(std::str::from_utf8(manifest)?)?;
    let url = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("package"))
        .and_then(|package| package.get("repository"))
        .and_then(toml::Value::as_str)
        .ok_or("workspace package has no repository URL")?;
    let name = url
        .strip_prefix("https://github.com/")
        .ok_or("workspace repository must be on GitHub.com")?;
    repository_url(name, "https://github.com")?;
    Ok(url.to_owned())
}

fn configure(original: &[u8], url: &str) -> Result<Vec<u8>> {
    let source = std::str::from_utf8(original)?;
    let package = Regex::new(r"(?m)^\[package\]\r?\n")?
        .find(source)
        .ok_or("missing package manifest")?;
    let repository = Regex::new(r#"(?m)^repository\s*=\s*"([^"]*)"\s*\r?$"#)?;
    if let Some(existing) = repository.captures(source) {
        if &existing[1] != url {
            return fail("package repository differs from the release repository");
        }
        return Ok(original.to_vec());
    }
    // Workspace inheritance already declares the repository; injecting a
    // second `repository = ...` string would be a TOML dotted-key conflict.
    // `run` verifies the workspace value matches the release repository.
    if uses_workspace_repository(original)? {
        return Ok(original.to_vec());
    }
    if Regex::new(r"(?m)^repository\s*=")?.is_match(source) {
        return fail("invalid package repository field");
    }
    let newline = if package.as_str().ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    Ok(format!(
        "{}repository = \"{url}\"{newline}{}",
        &source[..package.end()],
        &source[package.end()..]
    )
    .into_bytes())
}

// Keep the descriptor open through the command. Restore only our own change;
// concurrent edits must never be overwritten.
struct Restore {
    file: std::fs::File,
    original: Vec<u8>,
    configured: Vec<u8>,
    restored: bool,
}
impl Restore {
    fn restore(&mut self) -> Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut current = Vec::new();
        self.file.read_to_end(&mut current)?;
        if current != self.configured {
            return fail("manifest changed concurrently; refusing to overwrite it");
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&self.original)?;
        self.file.set_len(self.original.len() as u64)?;
        self.file.sync_all()?;
        self.restored = true;
        Ok(())
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        if !self.restored
            && let Err(error) = self.restore()
        {
            eprintln!("Could not restore distribution manifest: {error}");
        }
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let args = args.strip_prefix(&["--".into()]).unwrap_or(args);
    let (program, rest) = args
        .split_first()
        .ok_or("dist-repository requires a command")?;
    // Local verification uses the declared package repository when CI has
    // not supplied one. An explicit, conflicting repository still fails.
    let (original, _) = crate::publication::read_at(&root(), "crates/cli/Cargo.toml")?;
    let name = match std::env::var("GITHUB_REPOSITORY") {
        Ok(name) => name,
        Err(_) => match repository_name(&original) {
            Ok(name) => name,
            Err(_) => {
                // `repository.workspace = true` resolves via the root manifest.
                let (workspace, _) = crate::publication::read_at(&root(), "Cargo.toml")?;
                let url = workspace_repository_url(&workspace)?;
                url.strip_prefix("https://github.com/")
                    .ok_or("workspace repository must be on GitHub.com")?
                    .to_owned()
            }
        },
    };
    let url = repository_url(
        &name,
        &std::env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".into()),
    )?;
    if uses_workspace_repository(&original)? {
        let (workspace, _) = crate::publication::read_at(&root(), "Cargo.toml")?;
        if workspace_repository_url(&workspace)? != url {
            return fail("package repository differs from the release repository");
        }
    }
    // Check every path component using the same no-follow reader used for publication.
    let configured = configure(&original, &url)?;
    if configured == original {
        let status = Command::new(program)
            .args(rest)
            .env("GITHUB_REPOSITORY", &name)
            .current_dir(root())
            .status()?;
        return forward_status(status);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = options.open(root().join("crates/cli/Cargo.toml"))?;
    let mut guard = Restore {
        file,
        original,
        configured,
        restored: false,
    };
    let mut current = Vec::new();
    guard.file.read_to_end(&mut current)?;
    if current != guard.original {
        guard.restored = true;
        return fail("manifest changed before configuration");
    }
    guard.file.seek(SeekFrom::Start(0))?;
    guard.file.write_all(&guard.configured)?;
    guard.file.set_len(guard.configured.len() as u64)?;
    guard.file.sync_all()?;
    let status = Command::new(program)
        .args(rest)
        .env("GITHUB_REPOSITORY", &name)
        .current_dir(root())
        .status();
    guard.restore()?;
    forward_status(status?)
}

#[cfg(test)]
#[path = "distribution_tests.rs"]
mod tests;
