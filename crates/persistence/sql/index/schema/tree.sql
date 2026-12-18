CREATE TABLE IF NOT EXISTS tree (
       path BLOB PRIMARY KEY,
       volume INTEGER NOT NULL,
       file BLOB NOT NULL,
       kind INTEGER NOT NULL,
       length INTEGER NOT NULL,
       mtime_s INTEGER, mtime_ns INTEGER,
       ctime_s INTEGER, ctime_ns INTEGER,
       generation INTEGER NOT NULL DEFAULT 0,
       last_seen INTEGER NOT NULL
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS tree_seen ON tree(last_seen);
     CREATE INDEX IF NOT EXISTS tree_file ON tree(volume, file);
     CREATE TABLE IF NOT EXISTS volumes (
       volume INTEGER PRIMARY KEY,
       identity BLOB,
       anchor BLOB,
       last_seen INTEGER NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS dirty (
       path BLOB PRIMARY KEY
     ) WITHOUT ROWID;
