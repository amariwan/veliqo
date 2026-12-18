SELECT j.id,j.path,j.snapshot,j.attempts FROM jobs j
          LEFT JOIN observations o ON o.path=j.path AND o.snapshot=j.snapshot
          LEFT JOIN priority_hints h ON h.path=j.path AND h.snapshot=j.snapshot AND h.expires>=?1
          WHERE j.state IN ('queued','retry') AND j.due<=?1 AND j.cancel=0
          AND EXISTS(SELECT 1 FROM control WHERE singleton=1 AND enabled=1 AND paused=0)
          ORDER BY coalesce(o.priority,h.priority,1) DESC,j.due,j.id LIMIT 1
