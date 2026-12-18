-- Populate the materialized counts for plans created before version 9.
INSERT INTO content_groups(scope, size, digest, members)
SELECT scope, size, digest, count(*) FROM content_members
WHERE digest IS NOT NULL GROUP BY scope, size, digest;
PRAGMA user_version = 9;
