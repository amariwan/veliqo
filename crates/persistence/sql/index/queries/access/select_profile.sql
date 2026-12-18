SELECT length, mtime_s, mtime_ns, ctime_s, ctime_ns, first_seen, last_seen,
    last_read, last_write, reads, writes, sequential_reads, random_reads,
    read_bytes, write_bytes FROM access_profiles WHERE volume = ?1 AND file = ?2
