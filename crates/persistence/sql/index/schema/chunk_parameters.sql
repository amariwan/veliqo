-- Track mixed parameter sets so opening an unchanged index does not scan files.
CREATE TRIGGER IF NOT EXISTS files_track_chunk_params_insert
AFTER INSERT ON files
BEGIN
  UPDATE meta SET value = 1
  WHERE key = 'chunk_params_mixed' AND value = 0
    AND (SELECT value FROM meta WHERE key = 'chunk_params') IS NOT NEW.chunk_params;
END;
CREATE TRIGGER IF NOT EXISTS files_track_chunk_params_update
AFTER UPDATE OF chunk_params ON files
WHEN OLD.chunk_params IS NOT NEW.chunk_params
BEGIN
  UPDATE meta SET value = 1
  WHERE key = 'chunk_params_mixed' AND value = 0
    AND (SELECT value FROM meta WHERE key = 'chunk_params') IS NOT NEW.chunk_params;
END;
