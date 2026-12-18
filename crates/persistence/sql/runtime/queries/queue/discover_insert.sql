INSERT INTO discovery(path,snapshot,pending) VALUES(?1,?2,1)
            ON CONFLICT(path,snapshot) DO UPDATE SET pending=1
