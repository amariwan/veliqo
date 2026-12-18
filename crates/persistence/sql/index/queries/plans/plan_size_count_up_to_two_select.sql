SELECT count(*) FROM (SELECT 1 FROM content_members WHERE scope=?1 AND size=?2 LIMIT 2)
