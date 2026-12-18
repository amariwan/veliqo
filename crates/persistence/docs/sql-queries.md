<!-- Generated from docs/reference/sql-queries.md by cargo xtask docs generate. -->

# SQL query registry

Generated from the compiled SQL registry. Do not edit by hand.

See schema (`docs/architecture/schema.md`) for tables and indexes.

## Migration history

### Content index

- v1: Initial index
- v2: Filesystem tree and generation tracking
- v3: Chunk pages
- v4: Access profiles
- v5: Performance observations
- v6: Content plans
- v7: Bounded performance records
- v8: Chunk parameter consistency
- v9: Content groups
- v10: Incremental content Merkle trees
- v11: Separate fingerprint retention metadata

### Runtime queue

- v1: Initial runtime queue

## Registered statements

### `index.tree.lookup`

One recorded path unless invalidated Parameters: 1. Returns rows: true.

```sql
-- One recorded path, unless a pending invalidation covers it.
SELECT volume, file, kind, length, mtime_s, mtime_ns, ctime_s, ctime_ns, generation
FROM tree
WHERE path = ?1
  AND NOT EXISTS (SELECT 1 FROM dirty WHERE path = ?1)
```

### `index.tree.upsert`

Record one observed path Parameters: 11. Returns rows: false.

```sql
-- Record one observed path, replacing an older observation of the same path.
INSERT INTO tree
  (path, volume, file, kind, length, mtime_s, mtime_ns, ctime_s, ctime_ns,
   generation, last_seen)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
ON CONFLICT(path) DO UPDATE SET
  volume = excluded.volume, file = excluded.file, kind = excluded.kind,
  length = excluded.length, mtime_s = excluded.mtime_s,
  mtime_ns = excluded.mtime_ns, ctime_s = excluded.ctime_s,
  ctime_ns = excluded.ctime_ns, generation = excluded.generation,
  last_seen = excluded.last_seen
```

### `index.tree.settle`

Clear an invalidation for an observed path Parameters: 1. Returns rows: false.

```sql
-- The path was observed, so an earlier invalidation is settled.
DELETE FROM dirty WHERE path = ?1
```

### `index.tree.dirty_below`

Whether an invalidation lies below a range Parameters: 2. Returns rows: true.

```sql
-- Whether any invalidation lies strictly below a range.
SELECT EXISTS(SELECT 1 FROM dirty WHERE path >= ?1 AND path < ?2)
```

### `index.tree.delete_subtree`

Delete a path and its descendants Parameters: 3. Returns rows: false.

```sql
-- A path and everything recorded below it.
DELETE FROM tree WHERE path = ?1 OR (path >= ?2 AND path < ?3)
```

### `index.tree.mark_dirty`

Force a fresh walk of a path Parameters: 1. Returns rows: false.

```sql
-- Force a fresh walk of this path.
INSERT OR IGNORE INTO dirty (path) VALUES (?1)
```

### `index.tree.stream`

Bounded keyset pagination over a subtree Parameters: 4. Returns rows: true.

```sql
-- Bounded keyset pagination over the descendants of a path range.
SELECT path, volume, file, kind, length, mtime_s, mtime_ns, ctime_s, ctime_ns,
       generation
FROM tree
WHERE path >= ?1 AND path < ?2 AND path > ?3
ORDER BY path
LIMIT ?4
```

### `index.hashes.upsert`

Store one whole-file digest Parameters: 10. Returns rows: false.

```sql
-- Store one whole-file digest. Chunk data survives only when the stored row
-- describes the same identity; otherwise it belongs to an older version.
INSERT INTO files
  (volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, chunk_params,
   chunks, whole_hash, last_seen)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10)
ON CONFLICT(volume, file) DO UPDATE SET
  length = excluded.length, mtime_s = excluded.mtime_s,
  mtime_ns = excluded.mtime_ns, ctime_s = excluded.ctime_s,
  ctime_ns = excluded.ctime_ns,
  chunk_params = CASE WHEN files.length = excluded.length
      AND files.mtime_s IS excluded.mtime_s AND files.mtime_ns IS excluded.mtime_ns
      AND files.ctime_s IS excluded.ctime_s AND files.ctime_ns IS excluded.ctime_ns
    THEN files.chunk_params ELSE excluded.chunk_params END,
  chunks = CASE WHEN files.length = excluded.length
      AND files.mtime_s IS excluded.mtime_s AND files.mtime_ns IS excluded.mtime_ns
      AND files.ctime_s IS excluded.ctime_s AND files.ctime_ns IS excluded.ctime_ns
    THEN files.chunks ELSE NULL END,
  whole_hash = excluded.whole_hash, last_seen = excluded.last_seen
```

### `index.prune.stale_files`

Delete fingerprint rows past retention Parameters: 1. Returns rows: false.

```sql
-- Fingerprint rows not used for the retention window.
DELETE FROM files WHERE (volume, file) IN
  (SELECT volume, file FROM file_seen WHERE last_seen < ?1)
```

### `index.prune.budget_files`

Delete least recently used fingerprint rows Parameters: 1. Returns rows: false.

```sql
-- Least recently used fingerprint rows, for the storage budget.
DELETE FROM files WHERE (volume, file) IN
  (SELECT s.volume, s.file FROM file_seen AS s
   JOIN files AS f ON f.volume = s.volume AND f.file = s.file
   ORDER BY s.last_seen ASC, f.length ASC LIMIT ?1)
```

### `index.prune.budget_tree`

Delete least recently seen tree rows Parameters: 1. Returns rows: false.

```sql
-- Least recently seen tree rows, for the storage budget.
DELETE FROM tree WHERE path IN
  (SELECT path FROM tree ORDER BY last_seen ASC, path ASC LIMIT ?1)
```

### `index.volume.identity`

Read a device number's filesystem identity Parameters: 2. Returns rows: true.

```sql
-- Classifies a device number's stored identity: 0 unknown, 1 same, 2 replaced.
SELECT CASE WHEN identity IS NULL THEN 0 WHEN identity = ?2 THEN 1 ELSE 2 END,
       last_seen
FROM volumes WHERE volume = ?1
```

### `index.volume.touch`

Refresh a volume's last seen run Parameters: 2. Returns rows: false.

```sql
UPDATE volumes SET last_seen = max(last_seen, ?1) WHERE volume = ?2
```

### `index.volume.upsert`

Record a volume identity Parameters: 4. Returns rows: false.

```sql
INSERT INTO volumes (volume, identity, anchor, last_seen)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT(volume) DO UPDATE SET identity = excluded.identity,
  anchor = excluded.anchor, last_seen = excluded.last_seen
```

### `index.volume.delete_files`

Discard a volume's fingerprint rows Parameters: 1. Returns rows: false.

```sql
DELETE FROM files WHERE volume = ?1
```

### `index.volume.delete_tree`

Discard a volume's tree rows Parameters: 1. Returns rows: false.

```sql
DELETE FROM tree WHERE volume = ?1
```

### `index.files.write_row_insert`

Index files write row insert Parameters: 11. Returns rows: false.

```sql
INSERT INTO files (volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, chunk_params, chunks, whole_hash, last_seen) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) ON CONFLICT(volume, file) DO UPDATE SET length = excluded.length, mtime_s = excluded.mtime_s, mtime_ns = excluded.mtime_ns, ctime_s = excluded.ctime_s, ctime_ns = excluded.ctime_ns, chunk_params = excluded.chunk_params, chunks = excluded.chunks, whole_hash = excluded.whole_hash, last_seen = excluded.last_seen
```

### `index.files.prune_delete`

Index files prune delete Parameters: 1. Returns rows: false.

```sql
DELETE FROM access_profiles WHERE last_seen < ?1
```

### `index.files.prune_delete_2`

Index files prune delete 2 Parameters: 1. Returns rows: false.

```sql
DELETE FROM access_profiles WHERE (volume, file) IN
                     (SELECT volume, file FROM access_profiles ORDER BY last_seen DESC
                      LIMIT -1 OFFSET ?1)
```

### `index.files.prune_select`

Index files prune select Parameters: 0. Returns rows: true.

```sql
SELECT COUNT(*) FROM files
```

### `index.files.prune_pragma`

Index files prune pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA page_count
```

### `index.files.prune_pragma_2`

Index files prune pragma 2 Parameters: 0. Returns rows: true.

```sql
PRAGMA page_size
```

### `index.files.prune_delete_3`

Index files prune delete 3 Parameters: 1. Returns rows: false.

```sql
DELETE FROM access_profiles WHERE (volume, file) IN
                     (SELECT volume, file FROM access_profiles ORDER BY last_seen ASC LIMIT ?1)
```

### `index.files.prune_pragma_3`

Index files prune pragma 3 Parameters: 0. Returns rows: false.

```sql
PRAGMA incremental_vacuum;
```

### `index.files.remove_file_delete`

Index files remove file delete Parameters: 2. Returns rows: false.

```sql
DELETE FROM files WHERE volume = ?1 AND file = ?2
```

### `index.files.remove_file_delete_2`

Index files remove file delete 2 Parameters: 2. Returns rows: false.

```sql
DELETE FROM access_profiles WHERE volume = ?1 AND file = ?2
```

### `index.files.checkpoint_pragma`

Index files checkpoint pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA wal_checkpoint(TRUNCATE)
```

### `index.files.observe_volume_delete`

Index files observe volume delete Parameters: 1. Returns rows: false.

```sql
DELETE FROM performance_runs WHERE volume=?1
```

### `index.files.observe_volume_delete_2`

Index files observe volume delete 2 Parameters: 1. Returns rows: false.

```sql
DELETE FROM access_profiles WHERE volume=?1
```

### `index.files.remove_all_tree_rows_delete`

Index files remove all tree rows delete Parameters: 0. Returns rows: false.

```sql
DELETE FROM tree
```

### `index.files.remove_all_tree_rows_delete_2`

Index files remove all tree rows delete 2 Parameters: 0. Returns rows: false.

```sql
DELETE FROM dirty
```

### `index.files.compact_pragma`

Index files compact pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA optimize
```

### `index.files.stats_select`

Index files stats select Parameters: 0. Returns rows: true.

```sql
SELECT COUNT(*) FROM tree
```

### `index.files.stats_pragma`

Index files stats pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA freelist_count
```

### `index.files.load_chunks_bounded_select`

Index files load chunks bounded select Parameters: 9. Returns rows: true.

```sql
SELECT chunks FROM files WHERE volume = ?1 AND file = ?2 AND length = ?3 AND mtime_s IS ?4 AND mtime_ns IS ?5 AND ctime_s IS ?6 AND ctime_ns IS ?7 AND chunk_params = ?8 AND chunks IS NOT NULL AND length(chunks) <= ?9
```

### `index.files.load_chunks_batch`

Read bounded chunks for file identities Parameters: 4. Returns rows: true.

```sql
SELECT volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns,
       CASE WHEN length(chunks) <= ?2 THEN chunks END
FROM files WHERE chunk_params = ?1 AND (volume, file) IN (VALUES (?3, ?4))
```

### `index.files.visit_chunks_select`

Index files visit chunks select Parameters: 8. Returns rows: true.

```sql
SELECT EXISTS(SELECT 1 FROM files WHERE volume = ?1 AND file = ?2 AND length = ?3 AND mtime_s IS ?4 AND mtime_ns IS ?5 AND ctime_s IS ?6 AND ctime_ns IS ?7 AND chunk_params = ?8 AND chunks IS NULL AND EXISTS(SELECT 1 FROM chunk_pages WHERE volume = ?1 AND file = ?2 AND page = 0))
```

### `index.files.visit_chunks_select_2`

Index files visit chunks select 2 Parameters: 3. Returns rows: true.

```sql
SELECT page, CASE WHEN length(payload) <= ?3 THEN payload ELSE NULL END FROM chunk_pages WHERE volume = ?1 AND file = ?2 ORDER BY page
```

### `index.files.store_chunks_stream_insert`

Index files store chunks stream insert Parameters: 9. Returns rows: false.

```sql
INSERT INTO files (volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, chunk_params, chunks, whole_hash, last_seen) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, NULL, ?9) ON CONFLICT(volume, file) DO UPDATE SET whole_hash = CASE WHEN files.length = excluded.length AND files.mtime_s IS excluded.mtime_s AND files.mtime_ns IS excluded.mtime_ns AND files.ctime_s IS excluded.ctime_s AND files.ctime_ns IS excluded.ctime_ns THEN files.whole_hash ELSE NULL END, length = excluded.length, mtime_s = excluded.mtime_s, mtime_ns = excluded.mtime_ns, ctime_s = excluded.ctime_s, ctime_ns = excluded.ctime_ns, chunk_params = excluded.chunk_params, chunks = NULL, last_seen = excluded.last_seen
```

### `index.files.store_chunks_stream_delete`

Index files store chunks stream delete Parameters: 2. Returns rows: false.

```sql
DELETE FROM chunk_pages WHERE volume = ?1 AND file = ?2
```

### `index.files.store_chunks_stream_insert_2`

Index files store chunks stream insert 2 Parameters: 4. Returns rows: false.

```sql
INSERT INTO chunk_pages (volume, file, page, payload) VALUES (?1, ?2, ?3, ?4)
```

### `index.files.drop_update`

Index files drop update Parameters: 0. Returns rows: false.

```sql
UPDATE meta SET value = 1 WHERE key = 'clean'
```

### `index.files.open_configured_pragma`

Index files open configured pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA application_id
```

### `index.files.open_configured_pragma_2`

Index files open configured pragma 2 Parameters: 0. Returns rows: true.

```sql
PRAGMA user_version
```

### `index.files.open_configured_select`

Index files open configured select Parameters: 0. Returns rows: true.

```sql
SELECT COUNT(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'
```

### `index.files.open_configured_pragma_3`

Index files open configured pragma 3 Parameters: 0. Returns rows: true.

```sql
PRAGMA journal_mode = WAL
```

### `index.files.open_configured_update`

Index files open configured update Parameters: 1. Returns rows: false.

```sql
UPDATE files SET chunks = NULL, chunk_params = ?1 WHERE chunk_params != ?1
```

### `index.files.open_configured_select_2`

Index files open configured select 2 Parameters: 0. Returns rows: true.

```sql
SELECT value FROM meta WHERE key = 'clean'
```

### `index.files.open_configured_pragma_4`

Index files open configured pragma 4 Parameters: 0. Returns rows: true.

```sql
PRAGMA quick_check
```

### `index.files.open_configured_update_2`

Index files open configured update 2 Parameters: 0. Returns rows: false.

```sql
UPDATE meta SET value = 0 WHERE key = 'clean'
```

### `index.files.begin_run_update`

Index files begin run update Parameters: 0. Returns rows: false.

```sql
UPDATE meta SET value = value + 1 WHERE key = 'run'
```

### `index.files.begin_run_select`

Index files begin run select Parameters: 0. Returns rows: true.

```sql
SELECT value FROM meta WHERE key = 'run'
```

### `index.access.select_profile`

Index access select profile Parameters: 2. Returns rows: true.

```sql
SELECT length, mtime_s, mtime_ns, ctime_s, ctime_ns, first_seen, last_seen,
    last_read, last_write, reads, writes, sequential_reads, random_reads,
    read_bytes, write_bytes FROM access_profiles WHERE volume = ?1 AND file = ?2
```

### `index.access.store_profile`

Index access store profile Parameters: 17. Returns rows: false.

```sql
INSERT INTO access_profiles
     (volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, first_seen, last_seen,
      last_read, last_write, reads, writes, sequential_reads, random_reads, read_bytes, write_bytes)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
     ON CONFLICT(volume, file) DO UPDATE SET
       length=excluded.length, mtime_s=excluded.mtime_s, mtime_ns=excluded.mtime_ns,
       ctime_s=excluded.ctime_s, ctime_ns=excluded.ctime_ns,
       first_seen=excluded.first_seen, last_seen=excluded.last_seen,
       last_read=excluded.last_read, last_write=excluded.last_write, reads=excluded.reads,
       writes=excluded.writes, sequential_reads=excluded.sequential_reads,
       random_reads=excluded.random_reads, read_bytes=excluded.read_bytes,
       write_bytes=excluded.write_bytes
```

### `index.access.update_profile`

Index access update profile Parameters: 12. Returns rows: false.

```sql
UPDATE access_profiles SET
    first_seen=?3, last_seen=?4, last_read=?5, last_write=?6, reads=?7, writes=?8,
    sequential_reads=?9, random_reads=?10, read_bytes=?11, write_bytes=?12
    WHERE volume=?1 AND file=?2
```

### `index.access.update_same_time`

Index access update same time Parameters: 11. Returns rows: false.

```sql
UPDATE access_profiles SET
    first_seen=?3, last_read=?4, last_write=?5, reads=?6, writes=?7,
    sequential_reads=?8, random_reads=?9, read_bytes=?10, write_bytes=?11
    WHERE volume=?1 AND file=?2
```

### `index.access.update_read_counters`

Index access update read counters Parameters: 4. Returns rows: false.

```sql
UPDATE access_profiles SET reads=?3, read_bytes=?4
    WHERE volume=?1 AND file=?2
```

### `index.access.update_simple_read`

Index access update simple read Parameters: 9. Returns rows: false.

```sql
-- Update only the validated same second read subset.
UPDATE access_profiles
SET reads = min(reads + 1, 4294967295),
    read_bytes = read_bytes + min(?9, 9223372036854775807 - read_bytes)
WHERE volume = ?1 AND file = ?2
  AND length = ?3 AND mtime_s = ?4 AND mtime_ns = ?5
  AND ctime_s = ?6 AND ctime_ns = ?7
  AND first_seen = ?8 AND last_seen = ?8 AND last_read = ?8
  AND last_write IS NULL AND writes = 0 AND write_bytes = 0
  AND sequential_reads = 0 AND random_reads = 0
  AND typeof(length) = 'integer'
  AND typeof(mtime_s) = 'integer' AND typeof(mtime_ns) = 'integer'
  AND typeof(ctime_s) = 'integer' AND typeof(ctime_ns) = 'integer'
  AND typeof(first_seen) = 'integer' AND typeof(last_seen) = 'integer'
  AND typeof(last_read) = 'integer' AND typeof(writes) = 'integer'
  AND typeof(write_bytes) = 'integer'
  AND typeof(sequential_reads) = 'integer' AND typeof(random_reads) = 'integer'
  AND typeof(reads) = 'integer' AND reads BETWEEN 1 AND 4294967295
  AND typeof(read_bytes) = 'integer' AND read_bytes > 0
```

### `index.access.record_accesses_inner_select`

Index access record accesses inner select Parameters: 2. Returns rows: true.

```sql
SELECT EXISTS(SELECT 1 FROM volumes WHERE volume=?1 AND identity=?2)
```

### `index.performance.performance_snapshot_select`

Index performance performance snapshot select Parameters: 0. Returns rows: true.

```sql
SELECT CASE WHEN typeof(p.root)='blob' AND length(p.root)<=32768 THEN p.root END,
                       p.volume,v.identity,p.format,p.observed,p.elapsed_ms,p.freed_bytes,
                       CASE WHEN typeof(p.payload)='blob' AND
                         ((p.format=0 AND length(p.payload)<=16384) OR (p.format=1 AND length(p.payload)<=512))
                         THEN p.payload END
                     FROM performance_runs p JOIN volumes v ON v.volume=p.volume
                     WHERE typeof(v.identity)='blob' AND length(v.identity)<=256
                       AND p.id=(SELECT q.id FROM performance_runs q
                         WHERE q.volume=p.volume AND q.root=p.root ORDER BY q.id DESC LIMIT 1)
                     ORDER BY p.id DESC LIMIT 4097
```

### `index.performance.record_performance_insert`

Index performance record performance insert Parameters: 6. Returns rows: false.

```sql
INSERT INTO performance_runs(volume,root,observed,format,elapsed_ms,freed_bytes,payload)
             VALUES(?1,?2,?3,1,?4,?5,?6)
```

### `index.performance.record_performance_delete`

Index performance record performance delete Parameters: 2. Returns rows: false.

```sql
DELETE FROM performance_runs WHERE id =
             (SELECT id FROM performance_runs WHERE volume=?1 AND root=?2 ORDER BY id DESC LIMIT 1 OFFSET 16)
```

### `index.performance.record_performance_delete_2`

Index performance record performance delete 2 Parameters: 1. Returns rows: false.

```sql
DELETE FROM performance_runs WHERE id <= ?1
```

### `index.performance.latest_performance_select`

Index performance latest performance select Parameters: 3. Returns rows: true.

```sql
SELECT p.format,p.observed,p.elapsed_ms,p.freed_bytes,
                    CASE WHEN typeof(p.payload)='blob' AND
                      ((p.format=0 AND length(p.payload)<=16384) OR (p.format=1 AND length(p.payload)<=512))
                      THEN p.payload END
                 FROM performance_runs p JOIN volumes v ON v.volume=p.volume
             WHERE p.volume=?1 AND p.root=?2 AND v.identity=?3 ORDER BY p.id DESC LIMIT 1
```

### `index.plans.plan_state_select`

Index plans plan state select Parameters: 1. Returns rows: true.

```sql
SELECT revision, checkpoint, members, logical_bytes FROM content_plans WHERE scope=?1
```

### `index.plans.plan_member_select`

Index plans plan member select Parameters: 2. Returns rows: true.

```sql
SELECT path, stamp, digest FROM content_members WHERE scope=?1 AND path=?2
```

### `index.plans.plan_members_page_select`

Index plans plan members page select Parameters: 3. Returns rows: true.

```sql
SELECT m.path, m.stamp, m.digest FROM content_members m
             WHERE m.scope=?1 AND m.path>?2 AND m.digest IS NULL
             AND EXISTS (SELECT 1 FROM content_members p WHERE p.scope=m.scope
                         AND p.size=m.size AND p.path<>m.path)
             ORDER BY m.path LIMIT ?3
```

### `index.plans.plan_members_page_select_2`

Index plans plan members page select 2 Parameters: 3. Returns rows: true.

```sql
SELECT path, stamp, digest FROM content_members
             WHERE scope=?1 AND path>?2 ORDER BY path LIMIT ?3
```

### `index.plans.unhashed_plan_members_select`

Index plans unhashed plan members select Parameters: 2. Returns rows: true.

```sql
SELECT path, stamp, digest FROM content_members INDEXED BY content_size
WHERE scope=?1 AND size=?2 AND digest IS NULL LIMIT 2
```

### `index.plans.plan_size_count_up_to_two_select`

Index plans plan size count up to two select Parameters: 2. Returns rows: true.

```sql
SELECT count(*) FROM (SELECT 1 FROM content_members WHERE scope=?1 AND size=?2 LIMIT 2)
```

### `index.plans.visit_plan_candidates_select`

Index plans visit plan candidates select Parameters: 1. Returns rows: true.

```sql
SELECT g.size, g.digest, m.path, m.stamp, m.digest
FROM content_groups AS g INDEXED BY content_candidate_groups
CROSS JOIN content_members AS m INDEXED BY content_size
WHERE g.scope = ?1 AND g.members > 1
  AND m.scope = g.scope AND m.size = g.size AND m.digest = g.digest
ORDER BY g.size, g.digest, m.path
```

### `index.plans.write_plan_select`

Index plans write plan select Parameters: 1. Returns rows: true.

```sql
SELECT revision, members, logical_bytes FROM content_plans WHERE scope=?1
```

### `index.plans.write_plan_delete`

Index plans write plan delete Parameters: 1. Returns rows: false.

```sql
DELETE FROM content_members WHERE scope=?1
```

### `index.plans.write_plan_insert`

Index plans write plan insert Parameters: 3. Returns rows: false.

```sql
INSERT INTO content_plans(scope,revision,checkpoint,members,logical_bytes) VALUES(?1,?2,?3,0,0)
             ON CONFLICT(scope) DO UPDATE SET revision=excluded.revision, checkpoint=excluded.checkpoint
```

### `index.plans.write_plan_delete_2`

Index plans write plan delete 2 Parameters: 2. Returns rows: true.

```sql
DELETE FROM content_members WHERE scope=?1 AND path=?2 RETURNING length(path) + 72 + CASE WHEN digest IS NULL THEN 0 ELSE 32 END
```

### `index.plans.write_plan_insert_2`

Index plans write plan insert 2 Parameters: 5. Returns rows: false.

```sql
INSERT INTO content_members(scope,path,size,stamp,digest) VALUES(?1,?2,?3,?4,?5)
```

### `index.plans.write_plan_update`

Index plans write plan update Parameters: 3. Returns rows: false.

```sql
UPDATE content_plans SET members=?2, logical_bytes=?3 WHERE scope=?1
```

### `index.plans.delete_plan_groups`

Delete groups for a replaced plan Parameters: 1. Returns rows: false.

```sql
DELETE FROM content_groups WHERE scope=?1
```

### `index.plans.build_plan_groups`

Build groups for a replaced plan Parameters: 1. Returns rows: false.

```sql
INSERT INTO content_groups(scope, size, digest, members)
SELECT scope, size, digest, count(*) FROM content_members
WHERE scope=?1 AND digest IS NOT NULL GROUP BY scope, size, digest
```

### `index.plans.has_plan_members`

Check for existing plan members Parameters: 0. Returns rows: true.

```sql
SELECT EXISTS(SELECT 1 FROM content_members LIMIT 1) AS has_members
```

### `runtime.queue.store_snapshot_insert`

Runtime queue store snapshot insert Parameters: 3. Returns rows: false.

```sql
INSERT OR IGNORE INTO snapshots(digest,config,policy) VALUES(?1,?2,?3)
```

### `runtime.queue.store_snapshot_select`

Runtime queue store snapshot select Parameters: 1. Returns rows: true.

```sql
SELECT id FROM snapshots WHERE digest=?1
```

### `runtime.queue.store_snapshot_update`

Runtime queue store snapshot update Parameters: 2. Returns rows: false.

```sql
UPDATE control SET snapshot=?1,enabled=coalesce(?2,enabled) WHERE singleton=1
```

### `runtime.queue.store_snapshot_update_2`

Runtime queue store snapshot update 2 Parameters: 1. Returns rows: false.

```sql
UPDATE jobs SET cancel=1, state=CASE WHEN state='running' THEN state ELSE 'cancelled' END
          WHERE snapshot<>?1 AND state IN ('queued','retry','running')
```

### `runtime.queue.active_select`

Runtime queue active select Parameters: 0. Returns rows: true.

```sql
SELECT s.id,s.config,s.policy FROM snapshots s JOIN control c ON c.snapshot=s.id WHERE c.singleton=1
```

### `runtime.queue.snapshot_select`

Runtime queue snapshot select Parameters: 1. Returns rows: true.

```sql
SELECT id,config,policy FROM snapshots WHERE id=?1
```

### `runtime.queue.set_enabled_update`

Runtime queue set enabled update Parameters: 1. Returns rows: false.

```sql
UPDATE control SET enabled=?1 WHERE singleton=1
```

### `runtime.queue.set_paused_update`

Runtime queue set paused update Parameters: 1. Returns rows: false.

```sql
UPDATE control SET paused=?1 WHERE singleton=1
```

### `runtime.queue.status_select`

Runtime queue status select Parameters: 0. Returns rows: true.

```sql
SELECT enabled,paused,
          (SELECT count(*) FROM jobs WHERE state IN ('queued','retry')),
          (SELECT count(*) FROM jobs WHERE state='running'),
          (SELECT count(*) FROM jobs WHERE state='completed'),
          (SELECT count(*) FROM jobs WHERE state='failed'),
          (SELECT count(*) FROM jobs WHERE state='cancelled') FROM control WHERE singleton=1
```

### `runtime.queue.jobs_select`

Runtime queue jobs select Parameters: 1. Returns rows: true.

```sql
SELECT id,path,state,attempts,due,error FROM jobs ORDER BY id DESC LIMIT ?1
```

### `runtime.queue.recover_update`

Runtime queue recover update Parameters: 1. Returns rows: false.

```sql
UPDATE jobs SET state=CASE WHEN cancel=1 THEN 'cancelled'
           WHEN EXISTS(SELECT 1 FROM jobs newer WHERE newer.path=jobs.path AND newer.snapshot=jobs.snapshot
             AND newer.state IN ('queued','retry')) THEN 'cancelled' ELSE 'retry' END,
           due=?1,updated=?1,error='recovered after interruption' WHERE state='running'
```

### `runtime.queue.reconcile_select`

Runtime queue reconcile select Parameters: 1. Returns rows: true.

```sql
SELECT EXISTS(SELECT 1 FROM discovery WHERE snapshot=?1 AND pending=1)
```

### `runtime.queue.reconcile_delete`

Runtime queue reconcile delete Parameters: 1. Returns rows: false.

```sql
DELETE FROM discovery WHERE snapshot=?1 OR snapshot NOT IN (SELECT snapshot FROM control WHERE snapshot IS NOT NULL)
```

### `runtime.queue.reconcile_delete_2`

Runtime queue reconcile delete 2 Parameters: 1. Returns rows: false.

```sql
DELETE FROM discovered_files WHERE snapshot=?1 OR snapshot NOT IN (SELECT snapshot FROM control WHERE snapshot IS NOT NULL)
```

### `runtime.queue.reconcile_insert`

Runtime queue reconcile insert Parameters: 2. Returns rows: false.

```sql
INSERT OR IGNORE INTO discovery(path,snapshot) VALUES(?1,?2)
```

### `runtime.queue.discover_insert`

Runtime queue discover insert Parameters: 2. Returns rows: false.

```sql
INSERT INTO discovery(path,snapshot,pending) VALUES(?1,?2,1)
            ON CONFLICT(path,snapshot) DO UPDATE SET pending=1
```

### `runtime.queue.next_directory_select`

Runtime queue next directory select Parameters: 1. Returns rows: true.

```sql
SELECT path FROM discovery WHERE snapshot=?1 AND pending=1 ORDER BY rowid LIMIT 1
```

### `runtime.queue.expand_delete`

Runtime queue expand delete Parameters: 2. Returns rows: false.

```sql
DELETE FROM discovered_files WHERE parent=?1 AND snapshot=?2
```

### `runtime.queue.expand_insert`

Runtime queue expand insert Parameters: 4. Returns rows: false.

```sql
INSERT OR REPLACE INTO discovered_files(path,parent,snapshot,bytes) VALUES(?1,?2,?3,?4)
```

### `runtime.queue.expand_update`

Runtime queue expand update Parameters: 2. Returns rows: false.

```sql
UPDATE discovery SET pending=0 WHERE path=?1 AND snapshot=?2
```

### `runtime.queue.candidates_select`

Runtime queue candidates select Parameters: 2. Returns rows: true.

```sql
SELECT path,bytes FROM discovered_files
             WHERE snapshot=?1 AND parent<>?2 AND bytes IN
               (SELECT bytes FROM discovered_files WHERE snapshot=?1 AND parent=?2)
             ORDER BY path LIMIT 2048
```

### `runtime.queue.has_pending_select`

Runtime queue has pending select Parameters: 2. Returns rows: true.

```sql
SELECT EXISTS(SELECT 1 FROM jobs WHERE path=?1 AND snapshot=?2
            AND state IN ('queued','retry','running'))
```

### `runtime.queue.enqueue_with_cooldown_select`

Runtime queue enqueue with cooldown select Parameters: 2. Returns rows: true.

```sql
SELECT completed,zero_runs FROM observations WHERE path=?1 AND snapshot=?2
```

### `runtime.queue.enqueue_with_cooldown_insert`

Runtime queue enqueue with cooldown insert Parameters: 4. Returns rows: false.

```sql
INSERT OR IGNORE INTO jobs(path,snapshot,state,due,updated)
          SELECT ?1,?2,'queued',?3,?3 WHERE (SELECT count(*) FROM jobs WHERE state IN ('queued','retry')) < ?4
```

### `runtime.queue.record_observation_insert`

Runtime queue record observation insert Parameters: 4. Returns rows: false.

```sql
INSERT INTO observations(path,snapshot,priority,zero_runs,completed)
             SELECT path,snapshot,?2,?3,?4 FROM jobs WHERE id=?1
             ON CONFLICT(path,snapshot) DO UPDATE SET priority=excluded.priority,
             zero_runs=CASE WHEN ?3=0 THEN 0 ELSE min(observations.zero_runs+1, 16) END,
             completed=excluded.completed
```

### `index.access.update_advancing_read`

Index access update advancing read Parameters: 9. Returns rows: false.

```sql
-- Advance a validated simple read without decoding the profile in Rust.
UPDATE access_profiles
SET last_seen = ?8, last_read = ?8,
    reads = min(reads + 1, 4294967295),
    read_bytes = read_bytes + min(?9, 9223372036854775807 - read_bytes)
WHERE volume = ?1 AND file = ?2
  AND length = ?3 AND mtime_s = ?4 AND mtime_ns = ?5
  AND ctime_s = ?6 AND ctime_ns = ?7
  AND typeof(length) = 'integer'
  AND typeof(mtime_s) = 'integer' AND typeof(mtime_ns) = 'integer'
  AND typeof(ctime_s) = 'integer' AND typeof(ctime_ns) = 'integer'
  AND typeof(first_seen) = 'integer' AND first_seen >= 0
  AND typeof(last_seen) = 'integer' AND last_seen >= first_seen
  AND last_seen <= ?8 AND ?8 - first_seen < 2592000
  AND typeof(last_read) = 'integer' AND last_read = last_seen
  AND last_write IS NULL AND writes = 0 AND write_bytes = 0
  AND sequential_reads = 0 AND random_reads = 0
  AND typeof(writes) = 'integer' AND typeof(write_bytes) = 'integer'
  AND typeof(sequential_reads) = 'integer' AND typeof(random_reads) = 'integer'
  AND typeof(reads) = 'integer' AND reads BETWEEN 1 AND 4294967295
  AND typeof(read_bytes) = 'integer' AND read_bytes > 0
```

### `runtime.queue.hint_priority_insert`

Runtime queue hint priority insert Parameters: 4. Returns rows: false.

```sql
INSERT INTO priority_hints(path,snapshot,priority,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(path,snapshot) DO NOTHING
```

### `runtime.queue.hint_priority_update`

Runtime queue hint priority update Parameters: 4. Returns rows: false.

```sql
UPDATE priority_hints SET priority=?3,expires=?4
                 WHERE path=?1 AND snapshot=?2 AND (priority<>?3 OR expires<>?4)
```

### `runtime.queue.hint_priority_delete`

Runtime queue hint priority delete Parameters: 1. Returns rows: false.

```sql
DELETE FROM priority_hints WHERE expires < ?1
```

### `runtime.queue.hint_priority_delete_2`

Runtime queue hint priority delete 2 Parameters: 1. Returns rows: false.

```sql
DELETE FROM priority_hints WHERE rowid <= ?1
```

### `runtime.queue.claim_select`

Runtime queue claim select Parameters: 1. Returns rows: true.

```sql
SELECT j.id,j.path,j.snapshot,j.attempts FROM jobs j
          LEFT JOIN observations o ON o.path=j.path AND o.snapshot=j.snapshot
          LEFT JOIN priority_hints h ON h.path=j.path AND h.snapshot=j.snapshot AND h.expires>=?1
          WHERE j.state IN ('queued','retry') AND j.due<=?1 AND j.cancel=0
          AND EXISTS(SELECT 1 FROM control WHERE singleton=1 AND enabled=1 AND paused=0)
          ORDER BY coalesce(o.priority,h.priority,1) DESC,j.due,j.id LIMIT 1
```

### `runtime.queue.claim_update`

Runtime queue claim update Parameters: 2. Returns rows: false.

```sql
UPDATE jobs SET state='running',attempts=attempts+1,updated=?1 WHERE id=?2
```

### `runtime.queue.finish_update`

Runtime queue finish update Parameters: 4. Returns rows: false.

```sql
UPDATE OR IGNORE jobs SET state=?1,due=?2,updated=?2,error=?3,
          attempts=CASE WHEN ?1='retry' AND ?3='stopped' THEN max(attempts-1,0) ELSE attempts END
          WHERE id=?4 AND state='running'
```

### `runtime.queue.finish_update_2`

Runtime queue finish update 2 Parameters: 1. Returns rows: false.

```sql
UPDATE jobs SET state='cancelled',error='superseded by pending job'
                WHERE id=?1 AND state='running'
```

### `runtime.queue.cancel_update`

Runtime queue cancel update Parameters: 1. Returns rows: false.

```sql
UPDATE jobs SET cancel=1,state=CASE WHEN state='running' THEN state ELSE 'cancelled' END
           WHERE id=?1 AND state IN ('queued','retry','running')
```

### `runtime.queue.is_cancelled_select`

Runtime queue is cancelled select Parameters: 1. Returns rows: true.

```sql
SELECT cancel FROM jobs WHERE id=?1
```

### `runtime.queue.should_stop_select`

Runtime queue should stop select Parameters: 1. Returns rows: true.

```sql
SELECT j.cancel OR c.paused OR NOT c.enabled FROM jobs j CROSS JOIN control c
          WHERE j.id=?1 AND c.singleton=1
```

### `diagnostics.inspect.schema_select`

Diagnostics inspect schema select Parameters: 0. Returns rows: true.

```sql
SELECT type, name, tbl_name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name
```

### `diagnostics.inspect.tables_select`

Diagnostics inspect tables select Parameters: 0. Returns rows: true.

```sql
SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name
```

### `diagnostics.inspect.stats_pragma`

Diagnostics inspect stats pragma Parameters: 0. Returns rows: true.

```sql
PRAGMA journal_mode
```

### `diagnostics.inspect.stats_select`

Diagnostics inspect stats select Parameters: 1. Returns rows: true.

```sql
SELECT COUNT(*) FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%'
```

### `diagnostics.inspect.render_schema_select`

Diagnostics inspect render schema select Parameters: 0. Returns rows: true.

```sql
SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name
```

### `index.files.read_row`

Read one fingerprint by stable identity Parameters: 2. Returns rows: true.

```sql
SELECT length, mtime_s, mtime_ns, ctime_s, ctime_ns, chunk_params, whole_hash
FROM files WHERE volume = ?1 AND file = ?2
```

### `diagnostics.inspect.table_columns`

Read table column names Parameters: 1. Returns rows: true.

```sql
SELECT name FROM pragma_table_info(?1) ORDER BY cid
```

### `index.files.chunk_params_state`

Read chunk parameter consistency state Parameters: 0. Returns rows: true.

```sql
SELECT (SELECT value FROM meta WHERE key = 'chunk_params'),
       (SELECT value FROM meta WHERE key = 'chunk_params_mixed')
```

### `index.files.chunk_params_record`

Record consistent chunk parameters Parameters: 1. Returns rows: false.

```sql
INSERT INTO meta(key, value) VALUES ('chunk_params', ?1), ('chunk_params_mixed', 0)
ON CONFLICT(key) DO UPDATE SET value = excluded.value
```

### `index.access.select_batch`

Read a tile of up to 64 access profiles Parameters: 128. Returns rows: true.

```sql
WITH requested(pos, volume, file) AS (VALUES (0, ?1, ?2),
    (1, ?3, ?4),
    (2, ?5, ?6),
    (3, ?7, ?8),
    (4, ?9, ?10),
    (5, ?11, ?12),
    (6, ?13, ?14),
    (7, ?15, ?16),
    (8, ?17, ?18),
    (9, ?19, ?20),
    (10, ?21, ?22),
    (11, ?23, ?24),
    (12, ?25, ?26),
    (13, ?27, ?28),
    (14, ?29, ?30),
    (15, ?31, ?32),
    (16, ?33, ?34),
    (17, ?35, ?36),
    (18, ?37, ?38),
    (19, ?39, ?40),
    (20, ?41, ?42),
    (21, ?43, ?44),
    (22, ?45, ?46),
    (23, ?47, ?48),
    (24, ?49, ?50),
    (25, ?51, ?52),
    (26, ?53, ?54),
    (27, ?55, ?56),
    (28, ?57, ?58),
    (29, ?59, ?60),
    (30, ?61, ?62),
    (31, ?63, ?64),
    (32, ?65, ?66),
    (33, ?67, ?68),
    (34, ?69, ?70),
    (35, ?71, ?72),
    (36, ?73, ?74),
    (37, ?75, ?76),
    (38, ?77, ?78),
    (39, ?79, ?80),
    (40, ?81, ?82),
    (41, ?83, ?84),
    (42, ?85, ?86),
    (43, ?87, ?88),
    (44, ?89, ?90),
    (45, ?91, ?92),
    (46, ?93, ?94),
    (47, ?95, ?96),
    (48, ?97, ?98),
    (49, ?99, ?100),
    (50, ?101, ?102),
    (51, ?103, ?104),
    (52, ?105, ?106),
    (53, ?107, ?108),
    (54, ?109, ?110),
    (55, ?111, ?112),
    (56, ?113, ?114),
    (57, ?115, ?116),
    (58, ?117, ?118),
    (59, ?119, ?120),
    (60, ?121, ?122),
    (61, ?123, ?124),
    (62, ?125, ?126),
    (63, ?127, ?128))
SELECT r.pos, p.length, p.mtime_s, p.mtime_ns, p.ctime_s, p.ctime_ns,
       p.first_seen, p.last_seen, p.last_read, p.last_write, p.reads, p.writes,
       p.sequential_reads, p.random_reads, p.read_bytes, p.write_bytes
FROM requested r JOIN access_profiles p ON p.volume=r.volume AND p.file=r.file
```

### `index.tree.mark_seen`

Mark observed file identities as seen Parameters: 3. Returns rows: false.

```sql
UPDATE file_seen SET last_seen = ?1
WHERE (volume, file) IN (VALUES (?2, ?3)) AND last_seen < ?1
```

### `index.files.load_hashes_batch`

Read hashes for a batch of file identities Parameters: 2. Returns rows: true.

```sql
SELECT volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, whole_hash
FROM files WHERE (volume, file) IN (VALUES (?1, ?2))
```

### `diagnostics.inspect.integrity_check`

Check database and index integrity Parameters: 0. Returns rows: true.

```sql
PRAGMA integrity_check(100)
```

### `index.plans.plan_stamp_select`

Read a content plan fingerprint Parameters: 2. Returns rows: true.

```sql
SELECT stamp FROM content_members WHERE scope=?1 AND path=?2
```

### `index.tree.mark_pruned`

Invalidate tree rows before eviction Parameters: 1. Returns rows: false.

```sql
-- Keep a durable invalidation for each evicted row until it is observed again.
INSERT OR IGNORE INTO dirty (path)
SELECT path FROM tree ORDER BY last_seen ASC, path ASC LIMIT ?1
```
