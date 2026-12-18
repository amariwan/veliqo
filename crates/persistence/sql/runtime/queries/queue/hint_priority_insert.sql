INSERT INTO priority_hints(path,snapshot,priority,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(path,snapshot) DO NOTHING
