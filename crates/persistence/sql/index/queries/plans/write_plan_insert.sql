INSERT INTO content_plans(scope,revision,checkpoint,members,logical_bytes) VALUES(?1,?2,?3,0,0)
             ON CONFLICT(scope) DO UPDATE SET revision=excluded.revision, checkpoint=excluded.checkpoint
