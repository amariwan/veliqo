INSERT INTO meta(key, value) VALUES ('chunk_params', ?1), ('chunk_params_mixed', 0)
ON CONFLICT(key) DO UPDATE SET value = excluded.value
