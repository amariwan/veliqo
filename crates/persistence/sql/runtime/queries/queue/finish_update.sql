UPDATE OR IGNORE jobs SET state=?1,due=?2,updated=?2,error=?3,
          attempts=CASE WHEN ?1='retry' AND ?3='stopped' THEN max(attempts-1,0) ELSE attempts END
          WHERE id=?4 AND state='running'
