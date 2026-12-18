-- Classifies a device number's stored identity: 0 unknown, 1 same, 2 replaced.
SELECT CASE WHEN identity IS NULL THEN 0 WHEN identity = ?2 THEN 1 ELSE 2 END,
       last_seen
FROM volumes WHERE volume = ?1
