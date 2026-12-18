INSERT OR IGNORE INTO jobs(path,snapshot,state,due,updated)
          SELECT ?1,?2,'queued',?3,?3 WHERE (SELECT count(*) FROM jobs WHERE state IN ('queued','retry')) < ?4
