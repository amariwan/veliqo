SELECT length, mtime_s, mtime_ns, ctime_s, ctime_ns, chunk_params, whole_hash
FROM files WHERE volume = ?1 AND file = ?2
