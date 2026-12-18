CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE files (
  volume INTEGER NOT NULL,
  file BLOB NOT NULL,
  length INTEGER NOT NULL,
  mtime_s INTEGER, mtime_ns INTEGER,
  ctime_s INTEGER, ctime_ns INTEGER,
  generation INTEGER NOT NULL DEFAULT 0,
  chunk_params INTEGER NOT NULL,
  chunks BLOB,
  whole_hash BLOB,
  last_seen INTEGER NOT NULL,
  PRIMARY KEY (volume, file)
) WITHOUT ROWID;
