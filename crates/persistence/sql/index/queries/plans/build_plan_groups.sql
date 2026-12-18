INSERT INTO content_groups(scope, size, digest, members)
SELECT scope, size, digest, count(*) FROM content_members
WHERE scope=?1 AND digest IS NOT NULL GROUP BY scope, size, digest
