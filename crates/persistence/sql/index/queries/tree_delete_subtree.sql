-- A path and everything recorded below it.
DELETE FROM tree WHERE path = ?1 OR (path >= ?2 AND path < ?3)
