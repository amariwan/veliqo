-- Whether any invalidation lies strictly below a range.
SELECT EXISTS(SELECT 1 FROM dirty WHERE path >= ?1 AND path < ?2)
