-- Runtime queue schema. Created on every open; all statements are
-- idempotent so a restart never changes an existing queue.
CREATE TABLE IF NOT EXISTS snapshots (
  id INTEGER PRIMARY KEY, digest TEXT NOT NULL UNIQUE,
  config TEXT NOT NULL, policy TEXT
);
CREATE TABLE IF NOT EXISTS control (
  singleton INTEGER PRIMARY KEY CHECK(singleton=1),
  enabled INTEGER NOT NULL DEFAULT 0, paused INTEGER NOT NULL DEFAULT 0,
  snapshot INTEGER REFERENCES snapshots(id)
);
INSERT OR IGNORE INTO control(singleton) VALUES(1);
CREATE TABLE IF NOT EXISTS jobs (
  id INTEGER PRIMARY KEY, path TEXT NOT NULL,
  snapshot INTEGER NOT NULL REFERENCES snapshots(id),
  state TEXT NOT NULL CHECK(state IN ('queued','running','retry','completed','cancelled','failed')),
  attempts INTEGER NOT NULL DEFAULT 0, due INTEGER NOT NULL,
  updated INTEGER NOT NULL, cancel INTEGER NOT NULL DEFAULT 0,
  error TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS pending_job ON jobs(path,snapshot)
  WHERE state IN ('queued','retry');
CREATE INDEX IF NOT EXISTS ready_jobs ON jobs(state,due,id);
CREATE TABLE IF NOT EXISTS observations (
  path TEXT NOT NULL, snapshot INTEGER NOT NULL REFERENCES snapshots(id),
  priority INTEGER NOT NULL, zero_runs INTEGER NOT NULL, completed INTEGER NOT NULL,
  PRIMARY KEY(path,snapshot)
);
CREATE TABLE IF NOT EXISTS priority_hints (
  path TEXT NOT NULL, snapshot INTEGER NOT NULL REFERENCES snapshots(id),
  priority INTEGER NOT NULL, expires INTEGER NOT NULL, PRIMARY KEY(path,snapshot)
);
CREATE INDEX IF NOT EXISTS priority_expiry ON priority_hints(expires);
CREATE TABLE IF NOT EXISTS discovery (
  path TEXT NOT NULL, snapshot INTEGER NOT NULL REFERENCES snapshots(id),
  pending INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(path,snapshot)
);
CREATE TABLE IF NOT EXISTS discovered_files (
  path TEXT NOT NULL, parent TEXT NOT NULL,
  snapshot INTEGER NOT NULL REFERENCES snapshots(id), bytes INTEGER NOT NULL,
  PRIMARY KEY(path,snapshot)
);
CREATE INDEX IF NOT EXISTS discovered_sizes ON discovered_files(snapshot,bytes,parent);
