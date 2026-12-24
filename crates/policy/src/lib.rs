//! Deterministic optimization policy.
pub mod access;
pub mod calibration;
pub mod decision;
pub mod efficiency;
pub mod workload;

pub use workload::{
    AccessEvidence, Classification, WorkloadClass, classify, classify_with_history,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Native compression algorithms selectable by policy.
pub enum CompressionAlgorithm {
    /// Let the backend select the algorithm.
    Auto,
    /// Use the LZBITMAP format.
    Lzbitmap,
    /// Use the LZFSE format.
    Lzfse,
    /// Use the LZVN format.
    Lzvn,
    /// Use the zlib format.
    Zlib,
    /// Use the LZ4 format.
    Lz4,
    /// Use the raw LZ4 format.
    Lz4Raw,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Compression algorithm and minimum saving required by policy.
pub struct CompressionPolicy {
    /// Compression algorithm selected for this operation.
    pub algorithm: CompressionAlgorithm,
    /// Minimum percentage saving required by policy.
    pub min_saving_percent: u8,
}
impl Default for CompressionPolicy {
    fn default() -> Self {
        Self {
            algorithm: CompressionAlgorithm::Auto,
            min_saving_percent: 10,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
/// Requested operations and minimum eligible file size for a run.
pub struct RunPolicy {
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Whether deduplication is requested.
    pub dedupe: bool,
    /// Whether compression is requested.
    pub compress: bool,
    /// Minimum eligible file size in bytes.
    pub min_size: u64,
}
impl Default for RunPolicy {
    fn default() -> Self {
        Self {
            dry_run: false,
            dedupe: true,
            compress: true,
            min_size: 16 * 1024,
        }
    }
}

use serde::Deserialize;
use std::{io, path::Path};

/// Mandatory workload protection. These exclusions cannot be overridden by a policy rule.
pub mod protection {
    use std::{
        ffi::OsStr,
        path::{Component, Path},
    };

    fn name_matches(name: &OsStr, names: &[&str]) -> bool {
        names
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
    }

    /// Check a directory name before descending into it.
    pub fn directory_name(name: &OsStr) -> bool {
        const NAMES: &[&str] = &[
            ".git",
            ".hg",
            ".svn",
            "node_modules",
            ".venv",
            "venv",
            "target",
            "build",
            ".build",
            "dist",
            "deriveddata",
            ".gradle",
            ".next",
            ".cache",
            ".terraform",
            ".trash",
            ".docker",
            "containers",
            "cloudstorage",
            "mobile documents",
            "dropbox",
            "icloud drive",
            "google drive",
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
            "system volume information",
            "$recycle.bin",
        ];
        let bytes = name.as_encoded_bytes();
        name_matches(name, NAMES)
            || bytes
                .get(..11)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"onedrive - "))
            || bytes.eq_ignore_ascii_case(b"onedrive")
            || bytes
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case(b".trash-"))
            || [
                ".app",
                ".sparsebundle",
                ".vmwarevm",
                ".pvm",
                ".utm",
                ".photoslibrary",
                ".musiclibrary",
            ]
            .iter()
            .any(|suffix| ends_with(bytes, suffix))
    }

    /// Check a canonical directory, including its ancestors and system roots.
    pub fn directory(path: &Path) -> bool {
        const SYSTEM_ROOTS: &[&str] = &[
            "/System",
            "/Library",
            "/Applications",
            "/usr",
            "/bin",
            "/sbin",
            "/private/etc",
            "/private/var/db",
            "/private/var/vm",
            "/etc",
            "/proc",
            "/sys",
            "/dev",
            "/boot",
            "/lib",
            "/lib64",
            "/var/lib",
            "/run",
        ];
        // Compare components case insensitively on every platform, including macOS volumes
        // where the filesystem may fold case.
        let parts: Vec<_> = path
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        if parts.iter().any(|name| directory_name(name)) {
            return true;
        }
        if parts.windows(3).any(|p| {
            p[0].eq_ignore_ascii_case("Library")
                && p[1].eq_ignore_ascii_case("Caches")
                && p[2].eq_ignore_ascii_case("veliqo")
        }) || parts.windows(3).any(|p| {
            p[0].eq_ignore_ascii_case("AppData")
                && p[1].eq_ignore_ascii_case("Local")
                && p[2].eq_ignore_ascii_case("veliqo")
        }) {
            return true;
        }
        if !path.is_absolute() {
            return false;
        }
        SYSTEM_ROOTS.iter().any(|root| {
            let mut actual = parts.iter();
            Path::new(root)
                .components()
                .filter_map(|part| match part {
                    Component::Normal(name) => Some(name),
                    _ => None,
                })
                .all(|name| {
                    actual
                        .next()
                        .is_some_and(|part| part.eq_ignore_ascii_case(name))
                })
        })
    }

    /// Protect database files, their sidecars, and virtual machine disk images.
    pub fn file(path: &Path) -> bool {
        if path.parent().is_some_and(directory) {
            return true;
        }
        let Some(name) = path.file_name() else {
            return true;
        };
        file_name(name)
    }

    /// Check a file name once its containing directory has been checked.
    pub fn file_name(name: &OsStr) -> bool {
        let bytes = name.as_encoded_bytes();
        name_matches(name, &[".git", ".hg", ".svn", ".gitmodules"])
            // Replacement and recovery files may contain the only intact copy.
            || bytes.windows(b".veliqo-tmp.".len()).any(|part| part.eq_ignore_ascii_case(b".veliqo-tmp."))
            || bytes.windows(b".veliqo-changed".len()).any(|part| part.eq_ignore_ascii_case(b".veliqo-changed"))
            || [
                ".db",
                ".db3",
                ".sqlite",
                ".sqlite3",
                ".mdb",
                ".ldb",
                ".wal",
                ".shm",
                ".journal",
                ".db-wal",
                ".db-shm",
                ".db-journal",
                ".db3-wal",
                ".db3-shm",
                ".db3-journal",
                ".sqlite-wal",
                ".sqlite-shm",
                ".sqlite-journal",
                ".sqlite3-wal",
                ".sqlite3-shm",
                ".sqlite3-journal",
                ".vmdk",
                ".vdi",
                ".vhd",
                ".vhdx",
                ".qcow",
                ".qcow2",
                ".sparseimage",
                ".img",
            ]
            .iter()
            .any(|suffix| ends_with(bytes, suffix))
    }

    fn ends_with(bytes: &[u8], suffix: &str) -> bool {
        bytes
            .len()
            .checked_sub(suffix.len())
            .is_some_and(|offset| bytes[offset..].eq_ignore_ascii_case(suffix.as_bytes()))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: u32,
    profile: Option<String>,
    #[serde(default)]
    excludes: Vec<String>,
    #[serde(default)]
    rules: Vec<Rule>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    priority: i32,
    action: String,
    reason: String,
    when: Condition,
}
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    path_prefix: Option<String>,
    path_contains: Option<String>,
    extension: Option<String>,
    min_size_bytes: Option<u64>,
    max_size_bytes: Option<u64>,
    /// Matches a [`WorkloadClass`] name: hot, warm, cold or unknown.
    workload: Option<String>,
    default: Option<bool>,
    all: Option<Vec<Condition>>,
    any: Option<Vec<Condition>>,
    not: Option<Box<Condition>>,
}
impl Condition {
    fn valid(&self) -> bool {
        let count = [
            self.path_prefix.is_some(),
            self.path_contains.is_some(),
            self.extension.is_some(),
            self.min_size_bytes.is_some(),
            self.max_size_bytes.is_some(),
            self.workload.is_some(),
            self.default.is_some(),
            self.all.is_some(),
            self.any.is_some(),
            self.not.is_some(),
        ]
        .into_iter()
        .filter(|v| *v)
        .count();
        count == 1
            && self
                .workload
                .as_ref()
                .is_none_or(|name| WorkloadClass::parse(name).is_some())
            && self
                .all
                .as_ref()
                .is_none_or(|v| !v.is_empty() && v.iter().all(Self::valid))
            && self
                .any
                .as_ref()
                .is_none_or(|v| !v.is_empty() && v.iter().all(Self::valid))
            && self.not.as_ref().is_none_or(|v| v.valid())
    }
    fn matches(&self, evidence: &Evidence<'_>) -> bool {
        let path = evidence.path.to_string_lossy();
        if let Some(prefix) = &self.path_prefix {
            return evidence.path.starts_with(prefix);
        }
        if let Some(part) = &self.path_contains {
            return path.contains(part);
        }
        if let Some(ext) = &self.extension {
            return evidence
                .path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(ext));
        }
        if let Some(size) = self.min_size_bytes {
            return evidence.size_bytes >= size;
        }
        if let Some(size) = self.max_size_bytes {
            return evidence.size_bytes <= size;
        }
        if let Some(name) = &self.workload {
            return WorkloadClass::parse(name) == Some(evidence.workload);
        }
        if let Some(value) = self.default {
            return value;
        }
        if let Some(all) = &self.all {
            return all.iter().all(|c| c.matches(evidence));
        }
        if let Some(any) = &self.any {
            return any.iter().any(|c| c.matches(evidence));
        }
        self.not.as_ref().is_some_and(|c| !c.matches(evidence))
    }
}
#[derive(Debug, Default)]
/// Versioned policy state used to evaluate a run.
pub struct PolicySnapshot {
    profile: Option<String>,
    excludes: Vec<String>,
    rules: Vec<Rule>,
}
/// Observed facts supplied to a policy evaluation.
pub struct Evidence<'a> {
    /// Path of the file being evaluated.
    pub path: &'a Path,
    /// Size, in bytes.
    pub size_bytes: u64,
    /// Whether the candidate is a regular file.
    pub is_regular_file: bool,
    /// Classified from the backend's metadata; [`WorkloadClass::Unknown`] when
    /// the platform cannot provide trustworthy timestamps.
    pub workload: WorkloadClass,
}
/// Policy evaluation and its explanation.
pub struct Evaluation {
    /// Policy decision for the supplied candidate.
    pub decision: Decision,
}
/// Decision and the reasons that explain it.
pub struct Decision {
    /// Whether policy permits the proposed action.
    pub allowed: bool,
    /// Human readable explanations for the decision.
    pub notes: Vec<String>,
}
impl PolicySnapshot {
    /// Construct an empty value.
    pub fn empty() -> Self {
        Self::default()
    }
    /// Read and validate a policy document from the supplied TOML file.
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::from_text(&text)
    }
    /// Parse an immutable policy snapshot from its original text.
    pub fn from_text(text: &str) -> io::Result<Self> {
        let mut doc: Document =
            toml::from_str(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if doc.schema_version != 1
            || doc.rules.iter().any(|r| {
                r.id.is_empty()
                    || !matches!(r.action.as_str(), "allow" | "deny" | "exclude")
                    || !r.when.valid()
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid policy schema or rule",
            ));
        }
        doc.rules
            .sort_by(|a, b| b.priority.cmp(&a.priority).then(a.id.cmp(&b.id)));
        Ok(Self {
            profile: doc.profile,
            excludes: doc.excludes,
            rules: doc.rules,
        })
    }
    /// Optional descriptive name from the policy document.
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }
    /// Evaluate the supplied evidence against the current policy.
    pub fn evaluate(&self, evidence: &Evidence<'_>) -> Evaluation {
        let deny = |note| Evaluation {
            decision: Decision {
                allowed: false,
                notes: vec![note],
            },
        };
        if !evidence.is_regular_file {
            return deny("not a regular file".into());
        }
        if protection::file(evidence.path) {
            return deny("protected workload".into());
        }
        if self
            .excludes
            .iter()
            .any(|s| evidence.path.to_string_lossy().contains(s))
        {
            return deny("excluded by policy".into());
        }
        if let Some(rule) = self.rules.iter().find(|r| r.when.matches(evidence)) {
            return Evaluation {
                decision: Decision {
                    allowed: rule.action == "allow",
                    notes: vec![rule.reason.clone()],
                },
            };
        }
        Evaluation {
            decision: Decision {
                allowed: true,
                notes: Vec::new(),
            },
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
