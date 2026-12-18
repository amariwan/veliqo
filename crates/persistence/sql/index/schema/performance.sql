CREATE TABLE IF NOT EXISTS performance_runs (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      volume INTEGER NOT NULL, root BLOB NOT NULL CHECK(length(root) <= 32768),
      observed INTEGER NOT NULL CHECK(observed >= 0),
      format INTEGER NOT NULL CHECK(format IN (0,1)),
      elapsed_ms INTEGER, freed_bytes INTEGER,
      payload BLOB NOT NULL CHECK(length(payload) <= 16384)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS performance_scope ON performance_runs(volume,root,id DESC);
