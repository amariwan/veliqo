UPDATE jobs SET state='running',attempts=attempts+1,updated=?1 WHERE id=?2
