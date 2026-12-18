-- Least recently seen tree rows, for the storage budget.
DELETE FROM tree WHERE path IN
  (SELECT path FROM tree ORDER BY last_seen ASC, path ASC LIMIT ?1)
