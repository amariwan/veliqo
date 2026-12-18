-- Bounded keyset pagination over the descendants of a path range.
SELECT path, volume, file, kind, length, mtime_s, mtime_ns, ctime_s, ctime_ns,
       generation
FROM tree
WHERE path >= ?1 AND path < ?2 AND path > ?3
ORDER BY path
LIMIT ?4
