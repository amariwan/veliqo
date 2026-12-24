//! Public Veliqo SDK facade.
#![forbid(unsafe_code)]
pub use domain::optimization::{Algorithm, CancellationToken, OptimizeConfig, Profile};
pub use domain::report::*;
/// Native APFS backend (macOS only), including crash recovery.
#[cfg(target_os = "macos")]
pub use veliqo_apfs as apfs;
pub use veliqo_core as core;
pub use veliqo_domain as domain;
pub use veliqo_engine as engine;
pub use veliqo_persistence as persistence;
pub use veliqo_policy as policy;
pub use veliqo_system as system;
pub mod content_plan;
mod portable;
pub mod runtime;
pub mod watch;

/// Optional instrumentation for applications that can observe their own I/O.
/// Ordinary file access does not require this recorder.
pub struct AccessRecorder {
    index: persistence::ChunkIndex,
}

impl AccessRecorder {
    /// Open the same content index used by optimization.
    pub fn open(config: &OptimizeConfig) -> std::io::Result<Self> {
        let settings = persistence::IndexConfig::for_optimization(config).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "index is disabled or unavailable",
            )
        })?;
        let index = persistence::ChunkIndex::open(
            &settings,
            core::chunking::Params::default().fingerprint(),
        )?;
        Ok(Self { index })
    }

    /// Commit observations in batches of at most 1024. The caller must bind
    /// raw observations to the current volume; prefer `record_file` for a
    /// single descriptor. Earlier batches remain committed if a later one fails.
    pub fn record(&self, events: &[domain::access::AccessObservation]) -> std::io::Result<usize> {
        let mut recorded = 0;
        for batch in events.chunks(1024) {
            recorded += self.index.record_accesses(batch)?;
        }
        Ok(recorded)
    }

    /// Record a successful operation using the descriptor's filesystem identity.
    /// This also binds the profile to the volume before it is persisted.
    pub fn record_file(
        &self,
        file: &std::fs::File,
        kind: domain::access::AccessKind,
        bytes: u64,
    ) -> std::io::Result<bool> {
        let observation = Self::observation(file, kind, bytes)?;
        let identity = system::NativeBackend.file_volume_id(file)?;
        self.index.observe_volume(
            observation.file.id.volume,
            &identity,
            std::path::Path::new(""),
        )?;
        Ok(self.index.record_volume_accesses(
            observation.file.id.volume,
            &identity,
            &[observation],
        )? == 1)
    }

    /// Capture and persist up to 1024 successful operations. Descriptor and
    /// volume identities are checked before writing; each volume is committed
    /// in one transaction. Earlier volumes may commit if a later one fails.
    pub fn record_files(
        &self,
        files: &[(&std::fs::File, domain::access::AccessKind, u64)],
    ) -> std::io::Result<usize> {
        use std::collections::HashMap;
        if files.len() > 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "descriptor batch exceeds 1024",
            ));
        }
        let mut volumes = HashMap::<u64, (String, Vec<domain::access::AccessObservation>)>::new();
        for &(file, kind, bytes) in files {
            let observation = Self::observation(file, kind, bytes)?;
            let identity = system::NativeBackend.file_volume_id(file)?;
            let (expected, events) = volumes
                .entry(observation.file.id.volume)
                .or_insert_with(|| (identity.clone(), Vec::new()));
            if *expected != identity {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "conflicting volume identities in descriptor batch",
                ));
            }
            events.push(observation);
        }
        let mut recorded = 0;
        for (volume, (identity, events)) in volumes {
            self.index
                .observe_volume(volume, &identity, std::path::Path::new(""))?;
            recorded += self
                .index
                .record_volume_accesses(volume, &identity, &events)?;
        }
        Ok(recorded)
    }

    /// Build a bounded, allocation free lookup view for repeated predictions.
    pub fn snapshot(
        &self,
        files: &[domain::fingerprint::FileFingerprint],
    ) -> std::io::Result<persistence::AccessSnapshot> {
        self.index.access_snapshot(files)
    }

    /// Check the view at a batch boundary before reusing it.
    pub fn snapshot_is_current(
        &self,
        snapshot: &persistence::AccessSnapshot,
    ) -> std::io::Result<bool> {
        snapshot.is_current(&self.index)
    }

    /// Capture the current descriptor identity after a successful operation.
    /// Callers can buffer the returned event before recording it.
    pub fn observation(
        file: &std::fs::File,
        kind: domain::access::AccessKind,
        bytes: u64,
    ) -> std::io::Result<domain::access::AccessObservation> {
        use domain::filesystem::FilesystemBackend as _;
        let stamp = system::NativeBackend.stamp_file(file)?;
        let file = domain::fingerprint::FileFingerprint::from_stamp(&stamp).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "stable file identity unavailable",
            )
        })?;
        let at_unix_seconds = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .ok_or_else(|| std::io::Error::other("system clock is outside supported range"))?;
        Ok(domain::access::AccessObservation {
            file,
            at_unix_seconds,
            kind,
            bytes,
        })
    }
}
#[derive(Debug, Clone)]
/// SDK view of the result of an optimization run.
pub struct OptimizeReport {
    /// Whether this run only previews operations.
    pub dry_run: bool,
    inner: RunReport,
}
impl OptimizeReport {
    /// Serialize the report as JSON.
    pub fn to_json(&self) -> String {
        self.inner.to_json()
    }
    /// Borrow the run report without consuming the optimization result.
    pub fn report(&self) -> &RunReport {
        &self.inner
    }
}
impl std::ops::Deref for OptimizeReport {
    type Target = RunReport;
    fn deref(&self) -> &RunReport {
        &self.inner
    }
}
#[derive(Debug, Default, Clone)]
/// SDK entry point for previewing and executing an optimization.
pub struct Optimizer;
impl Optimizer {
    /// Create the stateless SDK entry point.
    pub fn new() -> Self {
        Self
    }
    /// Preview an optimization without applying filesystem changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use veliqo::{CancellationToken, OptimizeConfig, Optimizer};
    ///
    /// let root = std::env::temp_dir().join(format!("veliqo-doc-{}", std::process::id()));
    /// std::fs::create_dir_all(&root)?;
    /// std::fs::write(root.join("a.txt"), b"duplicate content")?;
    /// std::fs::write(root.join("b.txt"), b"duplicate content")?;
    /// let config = OptimizeConfig {
    ///     paths: vec![root.clone()],
    ///     min_size: 1,
    ///     ..Default::default()
    /// };
    /// let report = Optimizer::new().simulate(&config, &CancellationToken::new())?;
    /// assert!(report.dry_run);
    /// std::fs::remove_dir_all(&root)?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn simulate(
        &self,
        config: &OptimizeConfig,
        cancel: &CancellationToken,
    ) -> Result<OptimizeReport, std::io::Error> {
        let mut config = config.clone();
        config.dry_run = true;
        self.optimize(&config, cancel)
    }
    /// Run an optimization using the supplied configuration.
    pub fn optimize(
        &self,
        config: &OptimizeConfig,
        cancel: &CancellationToken,
    ) -> Result<OptimizeReport, std::io::Error> {
        self.optimize_with_progress(config, cancel, &mut domain::progress::NoProgress)
    }
    /// Optimizes while reporting typed progress events.
    ///
    /// Both paths report scan, plan and completion. Portable execution also
    /// reports per-target progress. Events run on the calling thread.
    pub fn optimize_with_progress(
        &self,
        config: &OptimizeConfig,
        cancel: &CancellationToken,
        progress: &mut impl domain::progress::ProgressSink,
    ) -> Result<OptimizeReport, std::io::Error> {
        config.validate()?;
        for path in &config.paths {
            std::fs::symlink_metadata(path).map_err(|error| {
                std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            })?;
        }
        if cancel.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        let root = config
            .paths
            .first()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no root"))?;
        let before = system::metrics::sample(root);
        let health = config
            .efficiency
            .endurance
            .as_ref()
            .and_then(system::metrics::device_health);
        let resources = system::resources::sample(root);
        let endurance_deferral =
            config
                .efficiency
                .endurance
                .as_ref()
                .and_then(|policy| match &health {
                    Some(h)
                        if h.health_passed != Some(false)
                            && h.percentage_used.is_some_and(|used| {
                                used < u64::from(policy.max_percentage_used)
                            }) =>
                    {
                        None
                    }
                    Some(_) => Some("device health or endurance threshold requires deferral"),
                    None => Some("configured device health is unavailable"),
                });
        let energy_deferral = (config.efficiency.defer_on_low_power_or_thermal
            && config.compress
            && (resources.low_power_mode == Some(true)
                || matches!(
                    resources.thermal_level.as_deref(),
                    Some("serious" | "critical")
                )))
        .then_some("compression deferred by power or thermal state");
        // The global guard also covers nested mount points discovered during a scan.
        // Dry runs are read-only and need no execution guard.
        let (_execution, _volumes) = if !config.dry_run {
            let directory = persistence::runtime::state_directory()?;
            let global = persistence::runtime::ProcessLock::acquire(
                &directory.join("optimization.lock.sqlite"),
            )?;
            // Root volume locks provide a stable coordination key. The global
            // guard also covers nested mount points discovered during scans.
            #[cfg(unix)]
            let volumes = {
                use std::os::unix::fs::MetadataExt;
                let mut ids = std::collections::BTreeSet::new();
                for path in &config.paths {
                    ids.insert(std::fs::metadata(path)?.dev());
                }
                ids.into_iter()
                    .map(|id| {
                        persistence::runtime::ProcessLock::acquire(
                            &directory.join(format!("volume-{id}.lock.sqlite")),
                        )
                    })
                    .collect::<std::io::Result<Vec<_>>>()?
            };
            #[cfg(not(unix))]
            let volumes: Vec<persistence::runtime::ProcessLock> = Vec::new();
            (Some(global), volumes)
        } else {
            (None, Vec::new())
        };
        let pressure = if config.pause_compression_on_pressure && config.compress {
            config
                .paths
                .first()
                .and_then(|path| config.compression_pressure(&system::resources::sample(path)))
        } else {
            None
        };
        let mut effective = config.clone();
        if pressure.is_some() || energy_deferral.is_some() {
            effective.compress = false;
        }
        // Explicit materialization remains available for recovery.
        if endurance_deferral.is_some() && !config.deoptimize {
            effective.compress = false;
            effective.dedupe = false;
            effective.partial_dedupe = false;
        }
        let config = &effective;
        let mut report =
            if let Some(result) = system::try_native_with_progress(config, cancel, progress) {
                let report = result.map(|inner| OptimizeReport {
                    dry_run: config.dry_run,
                    inner,
                })?;
                let mut report = report;
                if config.partial_dedupe {
                    report.inner.skipped.push(domain::report::SkipCount {
                        reason_code: domain::report::ReasonCode::Unsupported,
                        message: "partial deduplication is unavailable on the native APFS backend"
                            .into(),
                        count: 0,
                    });
                }
                report
            } else {
                portable::run(config, cancel, progress)?
            };
        if let Some(reason) = pressure {
            report.inner.skipped.push(domain::report::SkipCount {
                reason_code: domain::report::ReasonCode::ResourcePressure,
                message: format!("compression paused: {reason}"),
                count: 0,
            });
        }
        let after = system::metrics::sample(root);
        let native = std::mem::take(&mut report.inner.efficiency);
        let mut measured = system::metrics::interval(before, after);
        measured.submitted_payload_bytes = native.submitted_payload_bytes;
        measured.optimized_logical_bytes = native.optimized_logical_bytes;
        measured.accounted_reduction_bytes = native.accounted_reduction_bytes;
        measured.cooldown_skips = native.cooldown_skips;
        measured.payload_budget_skips = native.payload_budget_skips;
        measured.device_health = health;
        measured.scheduling_deferral = endurance_deferral
            .or(energy_deferral)
            .or(pressure)
            .map(str::to_owned);
        measured.finish_ratios(
            report.inner.scan.logical_bytes,
            report.inner.duration.scan_ns,
        );
        report.inner.efficiency = measured;
        Ok(report)
    }
}
