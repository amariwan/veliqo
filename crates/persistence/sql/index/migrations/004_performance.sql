CREATE TABLE IF NOT EXISTS performance_runs (
      id INTEGER PRIMARY KEY, volume INTEGER NOT NULL, root BLOB NOT NULL,
      observed INTEGER NOT NULL, payload TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS performance_scope ON performance_runs(volume,root,id DESC);
