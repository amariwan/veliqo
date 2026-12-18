CREATE TABLE IF NOT EXISTS chunk_pages (
       volume INTEGER NOT NULL, file BLOB NOT NULL, page INTEGER NOT NULL,
       payload BLOB NOT NULL, PRIMARY KEY (volume, file, page)
     ) WITHOUT ROWID;
     CREATE TRIGGER IF NOT EXISTS files_delete_chunk_pages AFTER DELETE ON files BEGIN
       DELETE FROM chunk_pages WHERE volume = OLD.volume AND file = OLD.file;
     END;
     CREATE TRIGGER IF NOT EXISTS files_invalidate_chunk_pages AFTER UPDATE ON files
     WHEN OLD.length != NEW.length OR OLD.mtime_s IS NOT NEW.mtime_s
       OR OLD.mtime_ns IS NOT NEW.mtime_ns OR OLD.ctime_s IS NOT NEW.ctime_s
       OR OLD.ctime_ns IS NOT NEW.ctime_ns OR OLD.chunk_params != NEW.chunk_params
       OR NEW.chunks IS NOT NULL
     BEGIN DELETE FROM chunk_pages WHERE volume = OLD.volume AND file = OLD.file; END;
