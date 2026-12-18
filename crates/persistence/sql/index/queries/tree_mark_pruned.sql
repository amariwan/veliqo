-- Keep a durable invalidation for each evicted row until it is observed again.
INSERT OR IGNORE INTO dirty (path)
SELECT path FROM tree ORDER BY last_seen ASC, path ASC LIMIT ?1
