SELECT path FROM discovery WHERE snapshot=?1 AND pending=1 ORDER BY rowid LIMIT 1
