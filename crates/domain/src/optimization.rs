//! Platform-independent optimization options and cancellation.
use crate::ResourceSnapshot;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// Read history from a source that observes every read in the stated interval.
/// Filesystem access timestamps alone do not provide this guarantee.
#[derive(Debug, Clone, Copy)]
pub struct ReadHistory {
    /// Identity of the file whose reads were observed.
    pub file_id: crate::filesystem::FileId,
    /// Start of the interval covered by the read observer.
    pub observed_since: SystemTime,
    /// Time of the most recent observed read, if any.
    pub last_read: Option<SystemTime>,
    /// Observed reads in the last day.
    pub reads_last_day: u64,
    /// Observed reads in the last month.
    pub reads_last_month: u64,
}

/// Cancellation token for cooperative stop.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}
impl CancellationToken {
    /// Create a token with no cancellation request pending.
    ///
    /// # Examples
    ///
    /// ```
    /// use veliqo_domain::optimization::CancellationToken;
    ///
    /// let token = CancellationToken::new();
    /// let worker = token.clone();
    /// assert!(!token.is_cancelled());
    /// worker.cancel();
    /// assert!(token.is_cancelled());
    /// ```
    pub fn new() -> Self {
        Self::default()
    }
    /// Request cancellation of pending work.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    /// Return whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || crate::interrupted()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
/// Compression algorithm supported by this backend.
pub enum Algorithm {
    #[default]
    /// Let the backend select the algorithm.
    Auto,
    /// Use the LZBITMAP format.
    Lzbitmap,
    /// Use the LZFSE format.
    Lzfse,
    /// Use the LZVN format.
    Lzvn,
}

/// Presets change optimization costs, never filesystem safety requirements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    /// Use the supplied policy settings.
    Custom,
    /// Prefer lower risk and resource use.
    Conservative,
    /// Favor access performance in policy decisions.
    MaximumPerformance,
    /// Balance savings and access performance.
    Balanced,
    /// Favor space savings within the safety rules.
    MaximumSavings,
    /// Adjust decisions using current observations.
    Adaptive,
}

/// Optional, explicitly selected SMART device. The caller must select the
/// physical device backing the requested paths. No privilege escalation is used.
#[derive(Debug, Clone)]
pub struct EndurancePolicy {
    /// Path to the smartctl executable.
    pub smartctl: PathBuf,
    /// Device identifier for the file.
    pub device: PathBuf,
    /// Defer background mutations at or above the device-reported percentage used.
    pub max_percentage_used: u8,
}

#[derive(Debug, Clone)]
/// Options controlling efficiency analysis.
pub struct EfficiencyOptions {
    /// Maximum bytes reserved for concurrent hashing buffers.
    pub hash_memory_bytes: u64,
    /// Maximum number of concurrent file reads while hashing.
    pub hash_read_concurrency: u64,
    /// Minimum time between compression attempts after a journaled mutation.
    pub cooldown_seconds: u64,
    /// Defer compression during low power mode or serious thermal pressure.
    pub defer_on_low_power_or_thermal: bool,
    /// Conservative per-run reservation for compression payload submissions.
    /// This does not bound filesystem or device writes.
    pub max_compression_payload_bytes: Option<u64>,
    /// Optional device endurance policy.
    pub endurance: Option<EndurancePolicy>,
}

/// Minimum memory required by one hashing buffer.
pub const MIN_HASH_MEMORY_BYTES: u64 = 64 * 1024;

impl Default for EfficiencyOptions {
    fn default() -> Self {
        Self {
            hash_memory_bytes: 8 * 1024 * 1024,
            hash_read_concurrency: 4,
            cooldown_seconds: 24 * 60 * 60,
            defer_on_low_power_or_thermal: true,
            max_compression_payload_bytes: None,
            endurance: None,
        }
    }
}

/// What a change watcher knows about the interval since the last scan.
///
/// Only a watcher that observed the whole interval may report `Tracked`, and
/// even then the tree is only a hint: every mutation revalidates the file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum IncrementalHints {
    /// No watcher covered the interval; cached identities are not consulted.
    #[default]
    None,
    /// A watcher covered the interval and saw changes only at these paths.
    Tracked(Vec<PathBuf>),
    /// Events were lost or a volume changed; discard the tree and rescan.
    Lost,
}

/// Platform-neutral optimization configuration.
#[derive(Debug, Clone)]
pub struct OptimizeConfig {
    /// Roots to discover and optimize.
    pub paths: Vec<PathBuf>,
    /// Options controlling resource and endurance decisions.
    pub efficiency: EfficiencyOptions,
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Whether deduplication is requested.
    pub dedupe: bool,
    /// Discover and share matching native ranges in otherwise different files.
    /// Disabled by default; only supported by validated native backends.
    pub partial_dedupe: bool,
    /// Whether compression is requested.
    pub compress: bool,
    /// Materialize compressed files back into plain files where the native
    /// filesystem supports it. Takes precedence over deduplication and
    /// compression for the run.
    pub deoptimize: bool,
    /// Compression algorithm selected for this operation.
    pub algorithm: Algorithm,
    /// Minimum eligible file size in bytes.
    pub min_size: u64,
    /// Minimum percentage saving required by policy.
    pub min_saving_percent: f64,
    /// Maximum measured read slowdown before an APFS replacement. `None`
    /// uses the native default budget.
    pub max_read_overhead_percent: Option<f64>,
    /// Pause compression when the sampled system is under resource pressure.
    pub pause_compression_on_pressure: bool,
    /// Avoid changing files with recent activity in adaptive mode.
    pub protect_hot_files: bool,
    /// Optional complete read histories, keyed by canonical absolute path.
    /// Supply only observations from a source with continuous coverage.
    pub read_histories: BTreeMap<PathBuf, ReadHistory>,
    /// Path patterns excluded from discovery.
    pub excludes: Vec<std::ffi::OsString>,
    /// Requested worker count, or the default when absent.
    pub threads: Option<usize>,
    /// Whether to request durable operation records.
    pub durable: bool,
    /// Whether planning may use the persistent cache.
    pub use_cache: bool,
    /// Overrides the platform-default fingerprint index location.
    pub index_path: Option<PathBuf>,
    /// SQLite page cache for the fingerprint index, in KiB.
    pub index_memory_kib: Option<u32>,
    /// Soft size budget for the fingerprint index database.
    pub index_max_bytes: Option<u64>,
    /// Change history for the persisted directory tree. Defaults to none,
    /// which keeps the tree as an unconsulted hint.
    pub incremental: IncrementalHints,
    /// Whether to emit detailed progress.
    pub verbose: bool,
    /// Optional path to the policy configuration.
    pub policy_path: Option<PathBuf>,
}
impl Default for OptimizeConfig {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            efficiency: EfficiencyOptions::default(),
            dry_run: false,
            dedupe: true,
            partial_dedupe: false,
            compress: true,
            deoptimize: false,
            algorithm: Algorithm::Auto,
            min_size: 16 * 1024,
            min_saving_percent: 10.0,
            max_read_overhead_percent: Some(5.0),
            pause_compression_on_pressure: false,
            protect_hot_files: false,
            read_histories: BTreeMap::new(),
            excludes: Vec::new(),
            threads: None,
            durable: false,
            use_cache: true,
            index_path: None,
            index_memory_kib: None,
            index_max_bytes: None,
            incremental: IncrementalHints::default(),
            verbose: false,
            policy_path: None,
        }
    }
}

impl OptimizeConfig {
    /// Apply a preset. Set individual options after this call to override them.
    pub fn with_profile(mut self, profile: Profile) -> Self {
        if profile == Profile::Custom {
            return self;
        }
        self.compress = true;
        self.min_size = 16 * 1024;
        self.min_saving_percent = 10.0;
        self.max_read_overhead_percent = None;
        match profile {
            Profile::Custom => {}
            Profile::Conservative => {
                self.min_size = 32 * 1024;
                self.min_saving_percent = 15.0;
                self.max_read_overhead_percent = Some(2.0);
            }
            Profile::MaximumPerformance => {
                self.compress = false;
                self.max_read_overhead_percent = Some(0.0);
            }
            Profile::Balanced | Profile::Adaptive => {
                self.min_size = 16 * 1024;
                self.min_saving_percent = 10.0;
                self.max_read_overhead_percent = Some(5.0);
            }
            Profile::MaximumSavings => {
                self.min_size = 4 * 1024;
                self.min_saving_percent = 5.0;
                self.max_read_overhead_percent = Some(15.0);
            }
        }
        self.pause_compression_on_pressure = profile == Profile::Adaptive;
        self.protect_hot_files = profile == Profile::Adaptive;
        self
    }

    /// Return a reason to pause compression using available advisory metrics.
    pub fn compression_pressure(&self, resources: &ResourceSnapshot) -> Option<&'static str> {
        if !self.pause_compression_on_pressure || !self.compress {
            return None;
        }
        resources.pressure_reason()
    }

    /// Validate options shared by the SDK and native adapters.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::PathBuf;
    /// use veliqo_domain::optimization::OptimizeConfig;
    ///
    /// let empty = OptimizeConfig::default();
    /// assert!(empty.validate().is_err());
    /// let config = OptimizeConfig { paths: vec![PathBuf::from("data")], ..Default::default() };
    /// assert!(config.validate().is_ok());
    /// ```
    pub fn validate(&self) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        let invalid = |message| Error::new(ErrorKind::InvalidInput, message);
        if self.paths.is_empty() {
            return Err(invalid("at least one path is required"));
        }
        if let Some(policy) = &self.efficiency.endurance
            && (!policy.smartctl.is_absolute()
                || !policy.device.is_absolute()
                || policy.max_percentage_used == 0
                || policy.max_percentage_used > 100)
        {
            return Err(invalid(
                "endurance requires absolute paths and a threshold from 1 to 100",
            ));
        }
        if self.efficiency.hash_memory_bytes < MIN_HASH_MEMORY_BYTES
            || self.efficiency.hash_read_concurrency == 0
        {
            return Err(invalid("hash budgets require at least 64 KiB and one read"));
        }
        if self.min_size == 0 {
            return Err(invalid("min_size must be greater than zero"));
        }
        if self.partial_dedupe && (!self.dedupe || self.deoptimize) {
            return Err(invalid(
                "partial_dedupe requires dedupe and cannot be used with deoptimization",
            ));
        }
        if !self.min_saving_percent.is_finite() || !(0.0..=100.0).contains(&self.min_saving_percent)
        {
            return Err(invalid("min_saving_percent must be between 0 and 100"));
        }
        if self.threads == Some(0) {
            return Err(invalid("threads must be greater than zero"));
        }
        if self
            .max_read_overhead_percent
            .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err(invalid(
                "max_read_overhead_percent must be finite and nonnegative",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "optimization_tests.rs"]
mod tests;
