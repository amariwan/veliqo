-- Materialized digest counts make candidate enumeration proportional to the
-- number of candidate groups and their members.
CREATE TABLE IF NOT EXISTS content_groups (
    scope BLOB NOT NULL,
    size INTEGER NOT NULL,
    digest BLOB NOT NULL CHECK(length(digest) = 32),
    members INTEGER NOT NULL CHECK(members >= 0),
    PRIMARY KEY (scope, size, digest),
    FOREIGN KEY (scope) REFERENCES content_plans(scope) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS content_candidate_groups
    ON content_groups(scope, size, digest) WHERE members > 1;
CREATE TRIGGER IF NOT EXISTS content_group_insert
AFTER INSERT ON content_members WHEN NEW.digest IS NOT NULL
BEGIN
    INSERT INTO content_groups(scope, size, digest, members)
    VALUES (NEW.scope, NEW.size, NEW.digest, 1)
    ON CONFLICT(scope, size, digest) DO UPDATE SET members = members + 1;
END;
CREATE TRIGGER IF NOT EXISTS content_group_delete
AFTER DELETE ON content_members WHEN OLD.digest IS NOT NULL
BEGIN
    UPDATE content_groups SET members = members - 1
    WHERE scope = OLD.scope AND size = OLD.size AND digest = OLD.digest;
    DELETE FROM content_groups
    WHERE scope = OLD.scope AND size = OLD.size AND digest = OLD.digest AND members = 0;
END;
CREATE TRIGGER IF NOT EXISTS content_group_no_update
BEFORE UPDATE OF scope, size, digest ON content_members
BEGIN
    SELECT RAISE(ABORT, 'replace content members instead of updating groups');
END;
