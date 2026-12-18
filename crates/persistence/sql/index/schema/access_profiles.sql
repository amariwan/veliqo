CREATE TABLE IF NOT EXISTS access_profiles (
       volume INTEGER NOT NULL, file BLOB NOT NULL,
       length INTEGER NOT NULL, mtime_s INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
       ctime_s INTEGER NOT NULL, ctime_ns INTEGER NOT NULL,
       first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
       last_read INTEGER, last_write INTEGER,
       reads INTEGER NOT NULL, writes INTEGER NOT NULL,
       sequential_reads INTEGER NOT NULL, random_reads INTEGER NOT NULL,
       read_bytes INTEGER NOT NULL, write_bytes INTEGER NOT NULL,
       PRIMARY KEY (volume, file)
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS access_seen ON access_profiles(last_seen);
