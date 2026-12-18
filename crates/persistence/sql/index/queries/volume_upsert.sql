INSERT INTO volumes (volume, identity, anchor, last_seen)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT(volume) DO UPDATE SET identity = excluded.identity,
  anchor = excluded.anchor, last_seen = excluded.last_seen
