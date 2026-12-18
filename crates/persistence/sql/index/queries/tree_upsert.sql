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
