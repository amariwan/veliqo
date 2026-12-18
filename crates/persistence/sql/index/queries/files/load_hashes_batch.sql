SELECT volume, file, length, mtime_s, mtime_ns, ctime_s, ctime_ns, whole_hash
FROM files WHERE (volume, file) IN (VALUES (?1, ?2))
