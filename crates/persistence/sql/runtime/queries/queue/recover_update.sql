UPDATE jobs SET state=CASE WHEN cancel=1 THEN 'cancelled'
           WHEN EXISTS(SELECT 1 FROM jobs newer WHERE newer.path=jobs.path AND newer.snapshot=jobs.snapshot
             AND newer.state IN ('queued','retry')) THEN 'cancelled' ELSE 'retry' END,
           due=?1,updated=?1,error='recovered after interruption' WHERE state='running'
