SELECT path,bytes FROM discovered_files
             WHERE snapshot=?1 AND parent<>?2 AND bytes IN
               (SELECT bytes FROM discovered_files WHERE snapshot=?1 AND parent=?2)
             ORDER BY path LIMIT 2048
