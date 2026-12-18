UPDATE access_profiles SET
    first_seen=?3, last_seen=?4, last_read=?5, last_write=?6, reads=?7, writes=?8,
    sequential_reads=?9, random_reads=?10, read_bytes=?11, write_bytes=?12
    WHERE volume=?1 AND file=?2
