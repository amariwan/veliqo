UPDATE volumes SET last_seen = max(last_seen, ?1) WHERE volume = ?2
