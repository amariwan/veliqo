INSERT INTO observations(path,snapshot,priority,zero_runs,completed)
             SELECT path,snapshot,?2,?3,?4 FROM jobs WHERE id=?1
             ON CONFLICT(path,snapshot) DO UPDATE SET priority=excluded.priority,
             zero_runs=CASE WHEN ?3=0 THEN 0 ELSE min(observations.zero_runs+1, 16) END,
             completed=excluded.completed
