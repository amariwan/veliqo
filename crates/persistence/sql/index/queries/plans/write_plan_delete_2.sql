DELETE FROM content_members WHERE scope=?1 AND path=?2 RETURNING length(path) + 72 + CASE WHEN digest IS NULL THEN 0 ELSE 32 END
