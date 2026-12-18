SELECT path, stamp, digest FROM content_members
             WHERE scope=?1 AND path>?2 ORDER BY path LIMIT ?3
