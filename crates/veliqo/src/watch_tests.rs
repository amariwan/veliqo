use super::*;
use std::sync::atomic::AtomicUsize;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-watch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("cannot create fixture: {error}"),
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn scopes_are_bounded_and_exclude_protected_and_state_paths() {
    let fixture = Fixture::new();
    let nested = fixture.0.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("file"), b"content").unwrap();
    fs::create_dir(fixture.0.join(".git")).unwrap();
    let config = OptimizeConfig {
        paths: vec![nested.clone(), fixture.0.clone()],
        excludes: vec!["ignored".into()],
        ..Default::default()
    };
    let scope = Scope::new(&config).unwrap();
    assert_eq!(scope.roots, vec![fixture.0.clone()]);
    assert_eq!(scope.affected(&nested.join("file")), Some(nested.clone()));
    assert_eq!(
        scope.affected(&nested.join("removed")),
        Some(nested.clone())
    );
    assert!(scope.affected(&fixture.0.join(".git/file")).is_none());
    assert!(scope.affected(&fixture.0.join("ignored/file")).is_none());
    assert!(
        scope
            .affected(&fixture.0.join("file.veliqo-changed"))
            .is_none()
    );
    assert!(scope.affected(&fixture.0.join("../outside")).is_none());

    let mut pending = Pending::default();
    pending.record(
        Ok(Event::new(EventKind::Any).add_path(nested.join("file"))),
        &scope,
        Instant::now(),
    );
    assert!(!pending.ready(Instant::now(), Duration::from_secs(1)));
    assert_eq!(pending.take_paths(&scope.roots), vec![nested]);
    pending.record(
        Err(notify::Error::generic("lost events")),
        &scope,
        Instant::now(),
    );
    assert!(pending.full && pending.rearm);
    assert!(pending.take_lost());
    assert_eq!(pending.take_paths(&scope.roots), scope.roots);
    pending.record(Ok(Event::new(EventKind::Any)), &scope, Instant::now());
    assert!(pending.full && pending.take_lost());
}

#[test]
fn pressure_is_conservative_when_free_space_is_unknown() {
    let options = WatchOptions::default();
    assert_eq!(
        pressure(&options, &ResourceSnapshot::default()),
        Some("free space unavailable")
    );
    let mut sample = ResourceSnapshot {
        available_disk_bytes: Some(1 << 31),
        low_power_mode: Some(true),
        ..Default::default()
    };
    assert_eq!(pressure(&options, &sample), Some("low power mode"));
    sample.low_power_mode = Some(false);
    assert_eq!(pressure(&options, &sample), None);
    sample.available_disk_bytes = Some(0);
    assert_eq!(pressure(&options, &sample), Some("low free space"));
}

#[cfg(unix)]
#[test]
fn replacing_a_file_with_a_symlink_schedules_its_parent_without_following_it() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let root = fixture.0.join("root");
    let outside = fixture.0.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    let path = root.join("file");
    fs::write(&path, b"original").unwrap();
    let config = OptimizeConfig {
        paths: vec![root.clone()],
        ..Default::default()
    };
    let scope = Scope::new(&config).unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&outside, &path).unwrap();
    assert_eq!(scope.affected(&path), Some(root.clone()));
    fs::remove_file(&path).unwrap();
    symlink(outside.join("missing"), &path).unwrap();
    assert_eq!(scope.affected(&path), Some(root));
}

#[test]
fn failed_reconciliation_preserves_the_loss_marker_until_success() {
    let fixture = Fixture::new();
    let config = OptimizeConfig {
        paths: vec![fixture.0.clone()],
        ..Default::default()
    };
    let scope = Scope::new(&config).unwrap();
    let mut pending = Pending::default();
    pending.record(
        Err(notify::Error::generic("lost events")),
        &scope,
        Instant::now(),
    );
    assert!(pending.take_lost());
    assert_eq!(pending.take_paths(&scope.roots), scope.roots);
    // The optimizer can fail before it discards the old tree.
    pending.retry_full();
    assert!(pending.full);
    assert!(pending.take_lost());
    assert_eq!(pending.take_paths(&scope.roots), scope.roots);
}

#[test]
fn replacing_a_watch_root_at_the_same_path_is_rejected() {
    let fixture = Fixture::new();
    let root = fixture.0.join("root");
    let original = fixture.0.join("original");
    fs::create_dir(&root).unwrap();
    let config = OptimizeConfig {
        paths: vec![root.clone()],
        ..Default::default()
    };
    let scope = Scope::new(&config).unwrap();
    scope.check_roots().unwrap();

    fs::rename(&root, &original).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(scope.check_roots().is_err());

    fs::remove_dir(&root).unwrap();
    fs::rename(&original, &root).unwrap();
    scope.check_roots().unwrap();
}

#[test]
fn native_events_trigger_a_second_scan_and_cancel() {
    let fixture = Fixture::new();
    let nested = fixture.0.join("nested");
    fs::create_dir(&nested).unwrap();
    let config = OptimizeConfig {
        paths: vec![fixture.0.clone()],
        dry_run: true,
        use_cache: false,
        dedupe: false,
        compress: false,
        min_size: 1,
        ..Default::default()
    };
    let options = WatchOptions {
        debounce: Duration::from_millis(50),
        full_scan_interval: Duration::from_secs(60),
        min_free_bytes: 0,
        pause_on_pressure: false,
    };
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let (send, receive) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        Optimizer::new().watch(&config, &options, &worker_cancel, |event| {
            if let WatchEvent::Completed(report) = event {
                send.send(report.scan.files).map_err(io::Error::other)?;
            }
            Ok(())
        })
    });
    let initial = receive.recv_timeout(Duration::from_secs(15));
    if initial.is_ok() {
        fs::write(nested.join("file"), b"new content").unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut changed = false;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match receive.recv_timeout(remaining) {
            Ok(files) if files > 0 => {
                changed = true;
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    cancel.cancel();
    let result = worker.join().unwrap();
    assert!(initial.is_ok(), "initial scan failed: {initial:?}");
    assert!(changed, "native event was not delivered");
    result.unwrap();
}

#[test]
fn reconciliation_interval_backs_off_only_without_work() {
    let configured = Duration::from_secs(900);
    assert_eq!(next_full_interval(configured, configured, true), configured);
    assert_eq!(
        next_full_interval(configured, configured, false),
        Duration::from_secs(1800)
    );
    // Never more than twice the configured interval.
    assert_eq!(
        next_full_interval(configured, Duration::from_secs(1800), false),
        Duration::from_secs(1800)
    );
    assert_eq!(
        next_full_interval(configured, Duration::from_secs(1800), true),
        configured
    );
}
