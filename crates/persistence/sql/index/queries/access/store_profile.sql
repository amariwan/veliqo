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
