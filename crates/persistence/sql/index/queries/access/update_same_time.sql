UPDATE access_profiles SET
    first_seen=?3, last_read=?4, last_write=?5, reads=?6, writes=?7,
    sequential_reads=?8, random_reads=?9, read_bytes=?10, write_bytes=?11
    WHERE volume=?1 AND file=?2
