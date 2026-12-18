SELECT path, stamp, digest FROM content_members INDEXED BY content_size
WHERE scope=?1 AND size=?2 AND digest IS NULL LIMIT 2
