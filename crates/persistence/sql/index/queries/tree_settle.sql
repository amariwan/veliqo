-- The path was observed, so an earlier invalidation is settled.
DELETE FROM dirty WHERE path = ?1
