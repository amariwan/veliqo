SELECT m.path, m.stamp, m.digest FROM content_members m
             WHERE m.scope=?1 AND m.path>?2 AND m.digest IS NULL
             AND EXISTS (SELECT 1 FROM content_members p WHERE p.scope=m.scope
                         AND p.size=m.size AND p.path<>m.path)
             ORDER BY m.path LIMIT ?3
