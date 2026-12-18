-- Keep retention updates separate from potentially large fingerprint blobs.
CREATE TABLE file_seen (
  volume INTEGER NOT NULL,
  file BLOB NOT NULL,
  last_seen INTEGER NOT NULL,
  PRIMARY KEY (volume, file)
) WITHOUT ROWID;
CREATE INDEX file_seen_run ON file_seen(last_seen);
CREATE TRIGGER files_seen_insert AFTER INSERT ON files
BEGIN
  INSERT INTO file_seen VALUES (NEW.volume, NEW.file, NEW.last_seen)
  ON CONFLICT(volume, file) DO UPDATE SET last_seen = max(last_seen, excluded.last_seen);
END;
CREATE TRIGGER files_seen_update AFTER UPDATE OF last_seen ON files
BEGIN
  INSERT INTO file_seen VALUES (NEW.volume, NEW.file, NEW.last_seen)
  ON CONFLICT(volume, file) DO UPDATE SET last_seen = max(last_seen, excluded.last_seen);
END;
CREATE TRIGGER files_seen_delete AFTER DELETE ON files
BEGIN
  DELETE FROM file_seen WHERE volume = OLD.volume AND file = OLD.file;
END;
