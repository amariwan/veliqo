-- Advance a validated simple read without decoding the profile in Rust.
UPDATE access_profiles
SET last_seen = ?8, last_read = ?8,
    reads = min(reads + 1, 4294967295),
    read_bytes = read_bytes + min(?9, 9223372036854775807 - read_bytes)
WHERE volume = ?1 AND file = ?2
  AND length = ?3 AND mtime_s = ?4 AND mtime_ns = ?5
  AND ctime_s = ?6 AND ctime_ns = ?7
  AND typeof(length) = 'integer'
  AND typeof(mtime_s) = 'integer' AND typeof(mtime_ns) = 'integer'
  AND typeof(ctime_s) = 'integer' AND typeof(ctime_ns) = 'integer'
  AND typeof(first_seen) = 'integer' AND first_seen >= 0
  AND typeof(last_seen) = 'integer' AND last_seen >= first_seen
  AND last_seen <= ?8 AND ?8 - first_seen < 2592000
  AND typeof(last_read) = 'integer' AND last_read = last_seen
  AND last_write IS NULL AND writes = 0 AND write_bytes = 0
  AND sequential_reads = 0 AND random_reads = 0
  AND typeof(writes) = 'integer' AND typeof(write_bytes) = 'integer'
  AND typeof(sequential_reads) = 'integer' AND typeof(random_reads) = 'integer'
  AND typeof(reads) = 'integer' AND reads BETWEEN 1 AND 4294967295
  AND typeof(read_bytes) = 'integer' AND read_bytes > 0
