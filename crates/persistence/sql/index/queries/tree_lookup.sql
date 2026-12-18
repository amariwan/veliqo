-- One recorded path, unless a pending invalidation covers it.
SELECT volume, file, kind, length, mtime_s, mtime_ns, ctime_s, ctime_ns, generation
FROM tree
WHERE path = ?1
  AND NOT EXISTS (SELECT 1 FROM dirty WHERE path = ?1)
