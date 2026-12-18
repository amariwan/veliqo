SELECT CASE WHEN typeof(p.root)='blob' AND length(p.root)<=32768 THEN p.root END,
                       p.volume,v.identity,p.format,p.observed,p.elapsed_ms,p.freed_bytes,
                       CASE WHEN typeof(p.payload)='blob' AND
                         ((p.format=0 AND length(p.payload)<=16384) OR (p.format=1 AND length(p.payload)<=512))
                         THEN p.payload END
                     FROM performance_runs p JOIN volumes v ON v.volume=p.volume
                     WHERE typeof(v.identity)='blob' AND length(v.identity)<=256
                       AND p.id=(SELECT q.id FROM performance_runs q
                         WHERE q.volume=p.volume AND q.root=p.root ORDER BY q.id DESC LIMIT 1)
                     ORDER BY p.id DESC LIMIT 4097
