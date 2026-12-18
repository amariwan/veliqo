SELECT volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns,
       CASE WHEN length(chunks) <= ?2 THEN chunks END
FROM files WHERE chunk_params = ?1 AND (volume, file) IN (VALUES (?3, ?4))
