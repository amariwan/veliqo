use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use veliqo_domain::filesystem::FileId;

#[test]
fn chunk_parameter_state_skips_unchanged_files_and_detects_other_writers() {
    let directory = temp_dir();
    let path = directory.join("index.sqlite");
    let index = ChunkIndex::open(&IndexConfig::new(path.clone()), 1).unwrap();
    let connection = Connection::open(&path).unwrap();
    connection.execute(
            "INSERT INTO files(volume,file,length,chunk_params,chunks,whole_hash,last_seen) VALUES (1,x'01',1,1,x'01',x'02',0)", []
        ).unwrap();
    let before = connection.total_changes();
    configure_chunk_parameters(&connection, 1).unwrap();
    assert_eq!(connection.total_changes(), before);
    // Simulate a second writer using another chunk configuration.
    connection.execute(
            "INSERT INTO files(volume,file,length,chunk_params,whole_hash,last_seen) VALUES (1,x'02',1,2,x'03',0)", []
        ).unwrap();
    connection
        .execute("INSERT INTO chunk_pages VALUES (1,x'02',0,x'01')", [])
        .unwrap();
    configure_chunk_parameters(&connection, 1).unwrap();
    let (parameters, hash, pages): (i64, Vec<u8>, i64) = connection.query_row(
            "SELECT chunk_params,whole_hash,(SELECT count(*) FROM chunk_pages) FROM files WHERE file=x'02'",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        ).unwrap();
    assert_eq!((parameters, hash, pages), (1, vec![3], 0));
    drop(connection);
    drop(index);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn concurrent_initialization_and_migration_are_serialized() {
    let directory = temp_dir();
    let path = directory.join("index.sqlite");
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            let path = path.clone();
            std::thread::spawn(move || {
                barrier.wait();
                ChunkIndex::open(&IndexConfig::new(path), 1).map(|_| ())
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap().unwrap();
    }
    std::fs::remove_dir_all(directory).unwrap();
}

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-index-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn key() -> FileFingerprint {
    FileFingerprint {
        id: FileId { volume: 1, file: 2 },
        length: 4096,
        modified: Some((3, 4)),
        change: Some((5, 6)),
    }
}

#[test]
fn persists_and_invalidates_fingerprints() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let chunk = ChunkFingerprint {
        offset: 0,
        length: 4096,
        hash: [7; 32],
    };
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.store_chunks(&key(), &[chunk]).unwrap();
        index.store_content_hash(&key(), [8; 32]).unwrap();
    }
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        assert_eq!(index.load_chunks(&key()).unwrap(), Some(vec![chunk]));
        assert_eq!(index.load_content_hash(&key()).unwrap(), Some([8; 32]));
        let changed = FileFingerprint {
            change: Some((5, 7)),
            ..key()
        };
        assert!(index.load_chunks(&changed).unwrap().is_none());
        ChunkCache::mark_seen(&index, &[key()]).unwrap();
        index.prune().unwrap();
    }
    {
        let index = ChunkIndex::open(&config, 2).unwrap();
        assert!(index.load_chunks(&key()).unwrap().is_none());
        assert_eq!(index.load_content_hash(&key()).unwrap(), Some([8; 32]));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn batched_chunks_match_exact_keys_and_individual_limits() {
    let dir = temp_dir();
    let index = ChunkIndex::open(&IndexConfig::new(dir.join("index.sqlite")), 1).unwrap();
    let chunk = ChunkFingerprint {
        offset: 0,
        length: 4096,
        hash: [7; 32],
    };
    index.store_chunks(&key(), &[chunk]).unwrap();
    let changed = FileFingerprint {
        change: Some((5, 7)),
        ..key()
    };
    let missing = FileFingerprint {
        id: FileId { volume: 1, file: 3 },
        ..key()
    };
    let mut requests = vec![(key(), 1), (changed, 1), (key(), 0), (missing, 1)];
    requests.extend(std::iter::repeat_n((key(), 1), 300));
    let results = index.load_chunks_many_bounded(&requests).unwrap();
    assert_eq!(results.len(), requests.len());
    for ((key, limit), result) in requests.iter().zip(results) {
        assert_eq!(result, index.load_chunks_bounded(key, *limit).unwrap());
    }
    assert!(index.load_chunks_many_bounded(&[]).unwrap().is_empty());
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn touching_fingerprints_does_not_rewrite_current_or_newer_rows() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let older = ChunkIndex::open(&config, 1).unwrap();
    older
        .store_chunks(
            &key(),
            &[ChunkFingerprint {
                offset: 0,
                length: 4096,
                hash: [7; 32],
            }],
        )
        .unwrap();
    let newer = ChunkIndex::open(&config, 1).unwrap();
    ChunkCache::mark_seen(&newer, &[key()]).unwrap();
    let changes = newer.lock().total_changes();
    ChunkCache::mark_seen(&newer, &[key()]).unwrap();
    assert_eq!(newer.lock().total_changes(), changes);
    ChunkCache::mark_seen(&older, &[key()]).unwrap();
    let seen: i64 = newer
        .lock()
        .query_row("SELECT last_seen FROM file_seen", [], |row| row.get(0))
        .unwrap();
    assert_eq!(seen, newer.run());
    drop(newer);
    drop(older);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn version_ten_retention_is_migrated_and_deleted_with_its_file() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let chunk = ChunkFingerprint {
        offset: 0,
        length: 4096,
        hash: [7; 32],
    };
    index.store_chunks(&key(), &[chunk]).unwrap();
    let original_run = index.run();
    index
        .lock()
        .execute_batch(
            "DROP TRIGGER files_seen_insert;
                 DROP TRIGGER files_seen_update;
                 DROP TRIGGER files_seen_delete;
                 DROP TABLE file_seen;
                 CREATE INDEX files_seen ON files(last_seen);
                 PRAGMA user_version = 10;",
        )
        .unwrap();
    drop(index);
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(index.load_chunks(&key()).unwrap(), Some(vec![chunk]));
    let migrated_run: i64 = index
        .lock()
        .query_row("SELECT last_seen FROM file_seen", [], |row| row.get(0))
        .unwrap();
    assert_eq!(migrated_run, original_run);
    index.lock().execute("DELETE FROM files", []).unwrap();
    let remaining: i64 = index
        .lock()
        .query_row("SELECT count(*) FROM file_seen", [], |row| row.get(0))
        .unwrap();
    assert_eq!(remaining, 0);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn streamed_pages_are_atomic_persistent_and_invalidated() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let count = CHUNKS_PER_PAGE * 2 + 3;
    let key = FileFingerprint {
        length: count as u64 * 4096,
        ..key()
    };
    let chunk = |i: usize| ChunkFingerprint {
        offset: i as u64 * 4096,
        length: 4096,
        hash: [7; 32],
    };
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.store_content_hash(&key, [8; 32]).unwrap();
        assert!(
            index
                .store_chunks_stream(&key, &mut |sink| {
                    for i in 0..count {
                        sink(chunk(i))?;
                    }
                    Ok(())
                })
                .unwrap()
        );
        // A failure after a page was written must roll the entire update back.
        assert!(
            index
                .store_chunks_stream(&key, &mut |sink| {
                    for i in 0..=CHUNKS_PER_PAGE {
                        sink(chunk(i))?;
                    }
                    Err(io::Error::other("interrupted producer"))
                })
                .is_err()
        );
    }
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        let mut seen = 0;
        assert!(
            index
                .visit_chunks(&key, &mut |page| {
                    assert!(page.len() <= CHUNKS_PER_PAGE);
                    for item in page {
                        assert_eq!(*item, chunk(seen));
                        seen += 1;
                    }
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(seen, count);
        assert_eq!(index.load_content_hash(&key).unwrap(), Some([8; 32]));
        let changed = FileFingerprint {
            change: Some((5, 7)),
            ..key
        };
        assert!(!index.visit_chunks(&changed, &mut |_| Ok(())).unwrap());
        index.store_content_hash(&changed, [9; 32]).unwrap();
        assert!(!index.visit_chunks(&key, &mut |_| Ok(())).unwrap());
        assert!(!index.visit_chunks(&changed, &mut |_| Ok(())).unwrap());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn foreign_and_damaged_files_are_preserved() {
    let dir = temp_dir();
    let path = dir.join("index.sqlite");
    let config = IndexConfig::new(path.clone());
    std::fs::write(&path, b"unrelated data").unwrap();
    assert!(ChunkIndex::open(&config, 1).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"unrelated data");
    std::fs::remove_file(&path).unwrap();
    {
        let foreign = Connection::open(&path).unwrap();
        foreign
            .execute_batch(
                "CREATE TABLE unrelated (value TEXT); INSERT INTO unrelated VALUES ('keep');",
            )
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    assert!(ChunkIndex::open(&config, 1).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn linked_indexes_are_rejected_without_changing_the_target() {
    use std::os::unix::fs::symlink;

    let dir = temp_dir();
    let original = dir.join("original");
    let linked = dir.join("index.sqlite");
    std::fs::write(&original, b"keep this file").unwrap();
    let config = IndexConfig::new(linked.clone());
    symlink(&original, &linked).unwrap();
    assert!(ChunkIndex::open(&config, 1).is_err());
    std::fs::remove_file(&linked).unwrap();
    std::fs::hard_link(&original, &linked).unwrap();
    assert!(ChunkIndex::open(&config, 1).is_err());
    assert_eq!(std::fs::read(&original).unwrap(), b"keep this file");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn damaged_owned_index_is_rebuilt_beside_the_original() {
    let dir = temp_dir();
    let path = dir.join("index.sqlite");
    let config = IndexConfig::new(path.clone());
    let chunk = ChunkFingerprint {
        offset: 0,
        length: 4096,
        hash: [7; 32],
    };
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.store_chunks(&key(), &[chunk]).unwrap();
        index.checkpoint().unwrap();
    }
    // Simulate a crash (unclean flag) followed by page damage.
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .execute("UPDATE meta SET value = 0 WHERE key = 'clean'", [])
            .unwrap();
        connection
            .query_row("PRAGMA journal_mode = DELETE", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap();
    }
    let length = std::fs::metadata(&path).unwrap().len();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(length / 2).unwrap();
    drop(file);

    // The damaged index is retained and a replacement is used instead.
    assert!(
        owned_by_veliqo(&path),
        "damaged index header is not recognized"
    );
    let damaged = std::fs::read(&path).unwrap();
    let canonical = std::fs::canonicalize(path.parent().unwrap())
        .unwrap()
        .join(path.file_name().unwrap());
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(index.recovered_from(), Some(canonical.as_path()));
    assert!(!index.tree_trusted());
    assert!(index.load_chunks(&key()).unwrap().is_none());
    drop(index);
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(index.recovered_from(), Some(canonical.as_path()));
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

fn stamp(path: &Path) -> FileStamp {
    let metadata = std::fs::symlink_metadata(path).unwrap();
    let stamp = NativeStamp.stamp(&metadata);
    // Stable std exposes no file identity off Unix. A path-derived identity
    // keeps the identity-keyed tree and budget rows exercised by these tests.
    #[cfg(not(unix))]
    let stamp = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut hasher);
        FileStamp {
            id: Some(FileId {
                volume: 1,
                file: u128::from(hasher.finish()),
            }),
            ..stamp
        }
    };
    stamp
}

struct NativeStamp;

impl NativeStamp {
    fn stamp(&self, metadata: &std::fs::Metadata) -> FileStamp {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            FileStamp {
                id: Some(FileId {
                    volume: metadata.dev(),
                    file: metadata.ino() as u128,
                }),
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: Some((metadata.ctime(), metadata.ctime_nsec())),
            }
        }
        #[cfg(not(unix))]
        {
            FileStamp {
                id: None,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: None,
            }
        }
    }
}

#[test]
fn budget_eviction_invalidates_ancestors_across_reopen() {
    let dir = temp_dir();
    let mut config = IndexConfig::new(dir.join("index.sqlite"));
    config.max_bytes = Some(1);
    config.max_entries = None;
    let root = dir.join("tree");
    let child = root.join("nested").join("file");
    let entry = TreeEntry::file(stamp(&dir));
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.record(&child, &entry).unwrap();
        assert_eq!(index.prune().unwrap().tree_removed, 1);
    }
    {
        let index = ChunkIndex::open(&config, 2).unwrap();
        index.set_tree_trusted(true);
        assert!(index.has_dirty_below(&root).unwrap());
        assert!(index.lookup(&child).unwrap().is_none());
        index.record(&child, &entry).unwrap();
        assert!(!index.has_dirty_below(&root).unwrap());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn byte_budget_prunes_tree_in_batches_when_no_fingerprints_remain() {
    let dir = temp_dir();
    let mut config = IndexConfig::new(dir.join("index.sqlite"));
    config.max_bytes = Some(1);
    config.max_entries = None;
    let root = dir.join("tree");
    let entry = TreeEntry::file(stamp(&dir));
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        let entries: Vec<_> = (0..1100)
            .map(|n| (root.join(format!("{n:04}")), entry.clone()))
            .collect();
        index.record_many(&entries).unwrap();
        let stats = index.prune().unwrap();
        assert_eq!(stats.tree_removed, 1100);
        index.set_tree_trusted(true);
        assert!(index.has_dirty_below(&root).unwrap());
        assert!(index.lookup(&entries[1099].0).unwrap().is_none());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn byte_budget_counts_evicted_access_profiles_without_fingerprints() {
    let dir = temp_dir();
    let mut config = IndexConfig::new(dir.join("index.sqlite"));
    config.max_bytes = Some(1);
    config.max_entries = None;
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index
            .lock()
            .execute_batch(
                "INSERT INTO access_profiles
                 (volume,file,length,mtime_s,mtime_ns,ctime_s,ctime_ns,first_seen,last_seen,
                  reads,writes,sequential_reads,random_reads,read_bytes,write_bytes)
                 VALUES (1,x'01',1,1,1,1,1,1,9223372036854775807,0,0,0,0,0,0),
                        (1,x'02',1,1,1,1,1,1,9223372036854775807,0,0,0,0,0,0),
                        (1,x'03',1,1,1,1,1,1,9223372036854775807,0,0,0,0,0,0)",
            )
            .unwrap();
        let stats = index.prune().unwrap();
        assert_eq!(stats.budget_removed, 3);
        assert_eq!(stats.tree_removed, 0);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tree_stream_pages_preserve_paths_and_identity() {
    let dir = temp_dir();
    let index = ChunkIndex::open(&IndexConfig::new(dir.join("index.sqlite")), 1).unwrap();
    let root = dir.join("tree");
    let entry = TreeEntry::file(stamp(&dir));
    let mut paths: Vec<_> = (0..STREAM_BATCH + 2)
        .map(|number| root.join(format!("file-{number:06}")))
        .collect();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        paths.push(root.join(std::ffi::OsString::from_vec(vec![b'x', 0xff])));
    }
    let entries: Vec<_> = paths
        .iter()
        .map(|path| (path.clone(), entry.clone()))
        .collect();
    index.record_many(&entries).unwrap();
    index.set_tree_trusted(true);
    let mut found = Vec::new();
    assert!(
        index
            .visit_subtree(&root, &mut |path, actual| {
                assert_eq!(actual.stamp, entry.stamp);
                // Callbacks may access the index without holding its connection lock.
                if found.is_empty() {
                    assert!(index.lookup(&path).unwrap().is_some());
                }
                found.push(path);
                true
            })
            .unwrap()
    );
    paths.sort();
    found.sort();
    assert_eq!(found, paths);
    assert!(!index.visit_subtree(&root, &mut |_, _| false).unwrap());
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tree_round_trips_and_respects_trust() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let child = dir.join("a").join("b.txt");
    std::fs::create_dir_all(child.parent().unwrap()).unwrap();
    std::fs::write(&child, b"content").unwrap();
    let root_entry = TreeEntry::directory(stamp(&dir));
    let child_entry = TreeEntry::file(stamp(&child));

    // Untrusted caches never answer.
    assert!(!index.trusted());
    assert!(index.lookup(&child).unwrap().is_none());
    index.record(&child, &child_entry).unwrap();
    index.record(&dir, &root_entry).unwrap();
    assert!(index.lookup(&child).unwrap().is_none());

    index.set_tree_trusted(true);
    assert_eq!(index.lookup(&child).unwrap(), Some(child_entry));
    assert_eq!(index.lookup(&dir).unwrap(), Some(root_entry));
    assert!(index.lookup(&dir.join("missing")).unwrap().is_none());

    let mut visited = Vec::new();
    assert!(
        index
            .visit_subtree(&dir, &mut |path, _| {
                visited.push(path.to_path_buf());
                true
            })
            .unwrap()
    );
    assert_eq!(visited, vec![child.clone()]);

    // Forgetting removes the path and its descendants.
    std::fs::create_dir_all(dir.join("a").join("c")).unwrap();
    index
        .record(
            &dir.join("a").join("c"),
            &TreeEntry::directory(stamp(&dir.join("a").join("c"))),
        )
        .unwrap();
    assert_eq!(index.forget_subtree(&dir.join("a")).unwrap(), 2);
    assert!(index.lookup(&child).unwrap().is_none());
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn volume_identity_change_discards_that_volume() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let file = dir.join("f");
    std::fs::write(&file, b"x").unwrap();
    let entry = TreeEntry::file(stamp(&file));
    let volume = entry.stamp.id.unwrap().volume;
    index.record(&file, &entry).unwrap();
    index
        .store_chunks(
            &FileFingerprint {
                id: entry.stamp.id.unwrap(),
                length: 1,
                modified: Some((1, 0)),
                change: Some((1, 0)),
            },
            &[],
        )
        .unwrap();
    index.set_tree_trusted(true);
    assert!(!index.observe_volume(volume, "fsid-a", &dir).unwrap());
    assert_eq!(index.lookup(&file).unwrap(), Some(entry));
    // A reused device number with a new identity invalidates everything.
    assert!(index.observe_volume(volume, "fsid-b", &dir).unwrap());
    assert!(!index.trusted());
    assert!(index.lookup(&file).unwrap().is_none());
    assert_eq!(index.stats().unwrap().files, 0);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compaction_and_stats_report_storage() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    for file in 0..64u128 {
        index
            .store_content_hash(
                &FileFingerprint {
                    id: FileId { volume: 1, file },
                    length: 8,
                    modified: Some((1, 0)),
                    change: Some((1, 0)),
                },
                [file as u8; 32],
            )
            .unwrap();
    }
    let stats = index.stats().unwrap();
    assert_eq!(stats.files, 64);
    assert!(stats.database_bytes > 0);
    let compact = index.compact().unwrap();
    assert_eq!(
        compact.freed_bytes,
        compact.before_bytes.saturating_sub(compact.after_bytes)
    );
    // Statistics are now built; another pass has nothing left to reclaim.
    let again = index.compact().unwrap();
    assert_eq!(again.freed_bytes, 0);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn version_one_databases_are_migrated_in_place() {
    let dir = temp_dir();
    let path = dir.join("index.sqlite");
    {
        // The exact v1 schema, written without this crate's code.
        let connection = Connection::open(&path).unwrap();
        connection
                .execute_batch(&format!(
                    "PRAGMA journal_mode = WAL;
                     CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
                     CREATE TABLE files (
                       volume INTEGER NOT NULL,
                       file BLOB NOT NULL,
                       length INTEGER NOT NULL,
                       mtime_s INTEGER, mtime_ns INTEGER,
                       ctime_s INTEGER, ctime_ns INTEGER,
                       chunk_params INTEGER NOT NULL,
                       chunks BLOB,
                       whole_hash BLOB,
                       last_seen INTEGER NOT NULL,
                       PRIMARY KEY (volume, file)
                     ) WITHOUT ROWID;
                     CREATE INDEX files_seen ON files(last_seen);
                     INSERT INTO meta (key, value) VALUES ('run', 5), ('clean', 1);
                     INSERT INTO files VALUES (1, x'02000000000000000000000000000000', 4096, 3, 4, 5, 6, 1, NULL, x'0808080808080808080808080808080808080808080808080808080808080808', 5);
                     PRAGMA application_id = {APPLICATION_ID};
                     PRAGMA user_version = 1;"
                ))
                .unwrap();
    }
    let config = IndexConfig::new(path.clone());
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        // The old row and its whole-file hash survive the migration.
        assert_eq!(index.load_content_hash(&key()).unwrap(), Some([8; 32]));
        assert_eq!(index.run(), 6);
        index.set_tree_trusted(true);
        index
            .record(&dir, &TreeEntry::directory(stamp(&dir)))
            .unwrap();
    }
    {
        let connection = Connection::open(&path).unwrap();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(index_columns(&connection), 12);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn index_columns(connection: &Connection) -> i64 {
    connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('files')",
            [],
            |row| row.get(0),
        )
        .unwrap()
}
