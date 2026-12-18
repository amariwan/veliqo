-- Optional deterministic Merkle treap for completed content plan observations.
CREATE TABLE IF NOT EXISTS content_merkle_nodes (
    scope BLOB NOT NULL,
    path BLOB NOT NULL,
    leaf BLOB NOT NULL CHECK(length(leaf) = 32),
    left_path BLOB,
    right_path BLOB,
    hash BLOB NOT NULL CHECK(length(hash) = 32),
    PRIMARY KEY (scope, path),
    FOREIGN KEY (scope) REFERENCES content_plans(scope) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS content_merkle_roots (
    scope BLOB PRIMARY KEY,
    root_path BLOB,
    hash BLOB NOT NULL CHECK(length(hash) = 32),
    FOREIGN KEY (scope) REFERENCES content_plans(scope) ON DELETE CASCADE
) WITHOUT ROWID;
