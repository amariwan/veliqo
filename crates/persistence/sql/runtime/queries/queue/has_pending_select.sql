SELECT EXISTS(SELECT 1 FROM jobs WHERE path=?1 AND snapshot=?2
            AND state IN ('queued','retry','running'))
