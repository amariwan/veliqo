CREATE TABLE IF NOT EXISTS content_plans (
    scope BLOB PRIMARY KEY CHECK(length(scope) = 32),
    revision INTEGER NOT NULL,
    checkpoint BLOB NOT NULL,
    members INTEGER NOT NULL,
    logical_bytes INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS content_members (
    scope BLOB NOT NULL,
    path BLOB NOT NULL,
    size INTEGER NOT NULL,
    stamp BLOB NOT NULL CHECK(length(stamp) = 64),
    digest BLOB CHECK(digest IS NULL OR length(digest) = 32),
    PRIMARY KEY (scope, path),
    FOREIGN KEY (scope) REFERENCES content_plans(scope) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS content_size ON content_members(scope, size, digest, path);
