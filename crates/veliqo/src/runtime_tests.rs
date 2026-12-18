use super::*;

#[test]
fn admission_respects_both_limits() {
    assert_eq!(admitted_workers(4, 0), None);
    assert_eq!(admitted_workers(0, 4), None);
    assert_eq!(admitted_workers(4, 2), Some(2));
    assert_eq!(admitted_workers(2, 4), Some(2));
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-lifecycle-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("fixture cleanup {}: {error}", self.0.display());
        }
    }
}

#[test]
fn replaced_runtime_root_requires_explicit_reload() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let root = fixture.0.join("files");
    let other = fixture.0.join("other");
    fs::create_dir(&root)?;
    fs::create_dir(&other)?;
    let root = fs::canonicalize(root)?;
    let other = fs::canonicalize(other)?;
    let config = fixture.0.join("runtime.toml");
    fs::write(
        &config,
        "version = 1\npaths = ['files', 'other']\nmin_free_bytes = 0\n",
    )?;
    let runtime = Runtime::new(fixture.0.join("state"));
    runtime.configure(&config, false)?;
    let snapshot = runtime
        .queue()?
        .active()?
        .ok_or_else(|| io::Error::other("no snapshot"))?;
    let stored = StoredConfig::decode(&snapshot.config)?;

    fs::rename(&root, fixture.0.join("original"))?;
    fs::create_dir(&root)?;
    assert!(runtime.schedule().is_err());
    assert!(runtime.run_once(&CancellationToken::new()).is_err());
    assert!(stored.validate_paths(&[root.join("file")]).is_err());
    stored.validate_paths(&[other.join("file")])?;

    let old_snapshot = serde_json::to_string(&stored.config).map_err(io::Error::other)?;
    assert!(StoredConfig::decode(&old_snapshot).is_err());

    runtime.reload(&config)?;
    runtime.schedule()?;
    Ok(())
}

#[test]
fn lifecycle_reloads_atomically_and_stops() -> io::Result<()> {
    let fixture = Fixture::new()?;
    fs::create_dir(fixture.0.join("files"))?;
    let config = fixture.0.join("runtime.toml");
    fs::write(
        &config,
        "version = 1\npaths = ['files']\nmin_free_bytes = 0\n",
    )?;
    let mut runtime = Runtime::new(fixture.0.join("state"));
    // Isolate the recovery gate from the machine's real journal.
    runtime.journal_path = Some(fixture.0.join("runs.jsonl"));
    runtime.configure(&config, false)?;
    let original = runtime
        .queue()?
        .active()?
        .ok_or_else(|| io::Error::other("no snapshot"))?;
    fs::write(&config, "version = 99\npaths = ['files']\n")?;
    assert!(runtime.reload(&config).is_err());
    assert_eq!(runtime.queue()?.active()?.map(|s| s.id), Some(original.id));
    assert!(!runtime.status()?.enabled);
    fs::write(
        &config,
        "version = 1\npaths = ['files']\nmin_free_bytes = 0\nmax_workers = 2\n",
    )?;
    runtime.reload(&config)?;
    assert!(!runtime.status()?.enabled);
    let current = runtime
        .queue()?
        .active()?
        .ok_or_else(|| io::Error::other("no snapshot"))?;
    assert_ne!(current.id, original.id);
    runtime.enable()?;
    runtime.pause()?;
    assert!(runtime.status()?.paused);
    runtime.resume()?;
    let queue = runtime.queue()?;
    let root = fs::canonicalize(fixture.0.join("files"))?;
    let root = root.to_str().ok_or_else(|| invalid("non UTF-8 fixture"))?;
    assert!(queue.enqueue(root, current.id, now(), 10)?);
    drop(queue);
    let stop = CancellationToken::new();
    let worker_stop = stop.clone();
    let worker_runtime = runtime.clone();
    let worker = std::thread::spawn(move || {
        worker_runtime.run_with_sampler(&worker_stop, |_| {
            crate::system::runtime_resources::Sample {
                resources: crate::domain::ResourceSnapshot {
                    available_disk_bytes: Some(u64::MAX),
                    parallelism: Some(4),
                    ..Default::default()
                },
                cpu_fraction: Some(0.1),
                foreground_cpu_fraction: Some(0.0),
                bytes_per_second: None,
                metadata_latency: Duration::ZERO,
                on_battery: Some(false),
            }
        })
    });
    // Generous deadline: the suite runs under heavy parallel load,
    // and completion (not speed) is what is being asserted.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut completed = false;
    while Instant::now() < deadline && !worker.is_finished() {
        if runtime.status()?.completed > 0 {
            completed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    runtime.disable()?;
    stop.cancel();
    worker
        .join()
        .map_err(|_| io::Error::other("runtime thread panicked"))??;
    assert!(
        completed,
        "scheduler did not complete the empty fixture job"
    );
    assert!(!runtime.status()?.enabled);
    Ok(())
}

#[test]
fn pressure_requires_two_healthy_samples() {
    let config = RuntimeConfig {
        version: 1,
        paths: vec!["/tmp".into()],
        policy: None,
        cooldown_seconds: 60,
        reconcile_seconds: 900,
        queue_depth: 256,
        budget_seconds: 300,
        min_free_bytes: 100,
        max_workers: 4,
    };
    let mut controller = Controller::default();
    let mut sample = crate::domain::ResourceSnapshot {
        available_disk_bytes: Some(1000),
        parallelism: Some(8),
        ..Default::default()
    };
    assert_eq!(controller.evaluate(&sample, &config, None).workers, 4);
    sample.low_power_mode = Some(true);
    assert_eq!(controller.evaluate(&sample, &config, None).workers, 0);
    sample.low_power_mode = Some(false);
    assert_eq!(controller.evaluate(&sample, &config, None).workers, 0);
    assert_eq!(controller.evaluate(&sample, &config, None).workers, 4);
    assert_eq!(
        controller
            .evaluate(&sample, &config, Some(Duration::from_millis(100)))
            .workers,
        0
    );
    assert!(retry_delay(5) > retry_delay(1));
}

#[test]
fn interactive_work_and_savings_affect_decisions() {
    let config = RuntimeConfig {
        version: 1,
        paths: vec!["/tmp".into()],
        policy: None,
        cooldown_seconds: 60,
        reconcile_seconds: 900,
        queue_depth: 256,
        budget_seconds: 300,
        min_free_bytes: 100,
        max_workers: 4,
    };
    let mut sample = crate::system::runtime_resources::Sample {
        resources: crate::domain::ResourceSnapshot {
            available_disk_bytes: Some(1000),
            parallelism: Some(8),
            ..Default::default()
        },
        cpu_fraction: Some(0.2),
        foreground_cpu_fraction: Some(0.5),
        bytes_per_second: None,
        metadata_latency: Duration::ZERO,
        on_battery: Some(false),
    };
    let mut controller = Controller::default();
    let decision = controller.evaluate_sample(&sample, &config);
    assert_eq!(decision.workload, Workload::Interactive);
    assert_eq!(decision.workers, 1);
    sample.on_battery = Some(true);
    assert_eq!(
        controller.evaluate_sample(&sample, &config).workload,
        Workload::Pressure
    );

    let facts = PriorityFacts {
        expected_savings: 1_000_000,
        cost_ms: 100,
        access_impact: 10,
        storage_pressure: 50,
        stability: 100,
        retry_eligible: true,
    };
    assert!(
        priority(&facts)
            > priority(&PriorityFacts {
                cost_ms: 10_000,
                ..facts
            })
    );
}

struct FakeJournal {
    records: Vec<crate::domain::JournalRecord>,
    corrupt_lines: u64,
}

impl crate::persistence::RunJournal for FakeJournal {
    fn record(&self, _record: &crate::domain::JournalRecord) -> io::Result<()> {
        Ok(())
    }
    fn scan(&self) -> io::Result<crate::persistence::JournalScan> {
        Ok(crate::persistence::JournalScan {
            records: self.records.clone(),
            corrupt_lines: self.corrupt_lines,
        })
    }
}

fn started_operation() -> crate::domain::JournalRecord {
    crate::domain::JournalRecord::operation(
        1,
        crate::domain::JournalOperation {
            action: crate::domain::JournalAction::Compress,
            target: "/fixture".into(),
            source: None,
            bytes: 1,
            outcome: crate::domain::JournalOutcome::Started,
            identity: None,
            content_hash: None,
        },
    )
}

#[test]
fn recovery_gate_blocks_autonomous_runs_with_unsettled_operations() {
    // Clean journal: allowed.
    let clean = FakeJournal {
        records: vec![],
        corrupt_lines: 0,
    };
    assert!(recovery_gate(&clean).is_ok());
    // Unreadable records may conceal a mutation: fail closed.
    let torn = FakeJournal {
        records: vec![],
        corrupt_lines: 2,
    };
    assert_eq!(
        recovery_gate(&torn).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    // Unsettled operation: blocked fail-closed.
    let interrupted = FakeJournal {
        records: vec![started_operation()],
        corrupt_lines: 0,
    };
    let error = recovery_gate(&interrupted).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(error.to_string().contains("recovery required"), "{error}");
    // Settled operation: allowed again.
    let settled = FakeJournal {
        records: vec![
            started_operation(),
            crate::domain::JournalRecord::operation(
                2,
                crate::domain::JournalOperation {
                    action: crate::domain::JournalAction::Compress,
                    target: "/fixture".into(),
                    source: None,
                    bytes: 1,
                    outcome: crate::domain::JournalOutcome::Completed,
                    identity: None,
                    content_hash: None,
                },
            ),
        ],
        corrupt_lines: 0,
    };
    assert!(recovery_gate(&settled).is_ok());
}
