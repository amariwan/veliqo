SELECT g.size, g.digest, m.path, m.stamp, m.digest
FROM content_groups AS g INDEXED BY content_candidate_groups
CROSS JOIN content_members AS m INDEXED BY content_size
WHERE g.scope = ?1 AND g.members > 1
  AND m.scope = g.scope AND m.size = g.size AND m.digest = g.digest
ORDER BY g.size, g.digest, m.path
