UPDATE jobs SET cancel=1,state=CASE WHEN state='running' THEN state ELSE 'cancelled' END
           WHERE id=?1 AND state IN ('queued','retry','running')
