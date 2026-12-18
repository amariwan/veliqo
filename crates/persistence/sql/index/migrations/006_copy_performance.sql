INSERT INTO performance_runs(id,volume,root,observed,format,payload)
      SELECT id,volume,CAST(root AS BLOB),observed,0,CAST(payload AS BLOB)
      FROM performance_runs_legacy
      WHERE typeof(id)='integer' AND id > 0 AND typeof(volume)='integer'
        AND typeof(observed)='integer' AND observed >= 0
        AND length(CAST(root AS BLOB)) <= 32768
        AND length(CAST(payload AS BLOB)) <= 16384;
    DROP TABLE performance_runs_legacy;
    DELETE FROM performance_runs WHERE id IN (
      SELECT id FROM (
        SELECT id, row_number() OVER (PARTITION BY volume,root ORDER BY id DESC) AS n
        FROM performance_runs
      ) WHERE n > 16
    );
    DELETE FROM performance_runs WHERE id IN (
      SELECT id FROM performance_runs ORDER BY id DESC LIMIT -1 OFFSET 16384
    );
