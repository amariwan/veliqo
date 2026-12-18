-- Preserve retention state while moving frequent touches out of blob rows.
INSERT INTO file_seen SELECT volume, file, last_seen FROM files;
DROP INDEX IF EXISTS files_seen;
PRAGMA user_version = 11;
