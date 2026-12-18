UPDATE file_seen SET last_seen = ?1
WHERE (volume, file) IN (VALUES (?2, ?3)) AND last_seen < ?1
