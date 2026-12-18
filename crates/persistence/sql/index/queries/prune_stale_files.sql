-- Fingerprint rows not used for the retention window.
DELETE FROM files WHERE (volume, file) IN
  (SELECT volume, file FROM file_seen WHERE last_seen < ?1)
