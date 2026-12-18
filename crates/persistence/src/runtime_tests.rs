use super::*;

#[test]
fn legacy_queue_is_adopted_and_future_or_foreign_queues_are_rejected() {
    let directory = fixture().unwrap();
    let path = directory.join("runtime.sqlite");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(crate::sql::runtime::SCHEMA)
        .unwrap();
    drop(connection);
    drop(Queue::open(&directory).unwrap());
    let connection = Connection::open(&path).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, QUEUE_VERSION);
    connection.pragma_update(None, "user_version", 99).unwrap();
    drop(connection);
    assert!(Queue::open(&directory).is_err());
    let connection = Connection::open(&path).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 99);
    connection
        .pragma_update(None, "user_version", QUEUE_VERSION)
        .unwrap();
    connection
        .pragma_update(None, "application_id", 42)
        .unwrap();
    drop(connection);
    assert!(Queue::open(&directory).is_err());
    fs::remove_dir_all(directory).unwrap();
}
use std::sync::atomic::{AtomicUsize, Ordering};
fn fixture() -> io::Result<PathBuf> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-runtime-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let builder = {
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            builder
        };
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}
#[test]
fn recovery_deduplicates_and_preserves_cancellation() -> io::Result<()> {
    let dir = fixture()?;
    let mut queue = Queue::open(&dir)?;
    assert!(!queue.status()?.enabled);
    queue.configure("a", "{}", None, true)?;
    let snap = queue
        .active()?
        .ok_or_else(|| io::Error::other("missing snapshot"))?;
    assert!(queue.enqueue("/a", snap.id, 0, 10)?);
    assert!(!queue.enqueue("/a", snap.id, 0, 10)?);
    let job = queue
        .claim(0)?
        .ok_or_else(|| io::Error::other("missing job"))?;
    assert_eq!(queue.recover(1)?, 1);
    let retry = queue
        .claim(1)?
        .ok_or_else(|| io::Error::other("missing retry"))?;
    assert_eq!(job.id, retry.id);
    queue.cancel(job.id)?;
    queue.recover(2)?;
    assert_eq!(queue.status()?.cancelled, 1);
    drop(queue);
    fs::remove_dir_all(dir)
}
#[test]
fn exclusive_lock_is_released_on_drop() -> io::Result<()> {
    let dir = fixture()?;
    let path = dir.join("lock.sqlite");
    let lock = ProcessLock::acquire(&path)?;
    assert_eq!(
        ProcessLock::acquire(&path).err().map(|e| e.kind()),
        Some(io::ErrorKind::WouldBlock)
    );
    drop(lock);
    drop(ProcessLock::acquire(&path)?);
    fs::remove_dir_all(dir)
}

#[test]
fn priority_hints_expire_and_prune_in_bounded_batches() -> io::Result<()> {
    let dir = fixture()?;
    let mut queue = Queue::open(&dir)?;
    queue.configure("first", "{}", None, true)?;
    let snapshot = queue
        .active()?
        .ok_or_else(|| io::Error::other("no snapshot"))?
        .id;
    {
        let tx = queue.connection.transaction().map_err(db_error)?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO priority_hints(path,snapshot,priority,expires) VALUES(?1,?2,1,?3)",
                )
                .map_err(db_error)?;
            for i in 1..16384 {
                insert
                    .execute(params![
                        format!("/seed/{i}"),
                        snapshot,
                        if i <= 32 { 1 } else { 1000 }
                    ])
                    .map_err(db_error)?;
            }
        }
        tx.commit().map_err(db_error)?;
    }
    for i in 0..65 {
        queue.hint_priority(&format!("/new/{i}"), snapshot, 2, 1000, 10)?;
    }
    // Updating an existing hint does not create another row or run a sweep.
    queue.hint_priority("/new/64", snapshot, 3, 1000, 10)?;
    queue.hint_priority("/expired", snapshot, 3, 1, 10)?;
    let (count, expired): (i64, i64) = queue
        .connection
        .query_row(
            "SELECT count(*), coalesce(sum(expires < 10),0) FROM priority_hints",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_error)?;
    assert_eq!((count, expired), (16384, 0));
    drop(queue);
    fs::remove_dir_all(dir)
}

#[test]
fn discovery_and_cooldowns_survive_reopen() -> io::Result<()> {
    let dir = fixture()?;
    let mut queue = Queue::open(&dir)?;
    queue.configure("first", "{}", Some("version = 1"), true)?;
    let snapshot = queue
        .active()?
        .ok_or_else(|| io::Error::other("no snapshot"))?;
    queue.reconcile(&[PathBuf::from("/root")], snapshot.id)?;
    queue.expand(
        "/root",
        snapshot.id,
        &["/root/child".into()],
        &[("/root/a".into(), 100)],
    )?;
    drop(queue);
    let mut queue = Queue::open(&dir)?;
    assert_eq!(
        queue.next_directory(snapshot.id)?.as_deref(),
        Some("/root/child")
    );
    queue.expand(
        "/root/child",
        snapshot.id,
        &[],
        &[("/root/child/b".into(), 100), ("/root/child/c".into(), 200)],
    )?;
    assert_eq!(
        queue.candidates("/root", snapshot.id)?,
        vec![("/root/child/b".into(), 100)]
    );
    assert!(queue.enqueue("/root/child", snapshot.id, 0, 10)?);
    let job = queue.claim(0)?.ok_or_else(|| io::Error::other("no job"))?;
    queue.record_observation(job.id, 5, 0, 10)?;
    queue.finish(job.id, JobState::Completed, 10, None)?;
    assert!(queue.enqueue_with_cooldown("/root/child", snapshot.id, 10, 10, 60)?);
    assert!(queue.claim(129)?.is_none());
    let job = queue
        .claim(130)?
        .ok_or_else(|| io::Error::other("no cooled job"))?;
    queue.record_observation(job.id, 20, 100, 130)?;
    queue.finish(job.id, JobState::Completed, 130, None)?;
    queue.configure("second", "{\"new\":true}", None, true)?;
    assert_eq!(queue.status()?.completed, 2);
    assert_eq!(
        queue.snapshot(snapshot.id)?.policy.as_deref(),
        Some("version = 1")
    );
    drop(queue);
    fs::remove_dir_all(dir)
}
