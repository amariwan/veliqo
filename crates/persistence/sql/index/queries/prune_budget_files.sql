-- Least recently used fingerprint rows, for the storage budget.
DELETE FROM files WHERE (volume, file) IN
  (SELECT s.volume, s.file FROM file_seen AS s
   JOIN files AS f ON f.volume = s.volume AND f.file = s.file
   ORDER BY s.last_seen ASC, f.length ASC LIMIT ?1)
