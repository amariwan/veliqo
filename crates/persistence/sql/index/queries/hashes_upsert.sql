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
