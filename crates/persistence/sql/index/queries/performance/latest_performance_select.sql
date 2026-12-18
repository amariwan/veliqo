SELECT p.format,p.observed,p.elapsed_ms,p.freed_bytes,
                    CASE WHEN typeof(p.payload)='blob' AND
                      ((p.format=0 AND length(p.payload)<=16384) OR (p.format=1 AND length(p.payload)<=512))
                      THEN p.payload END
                 FROM performance_runs p JOIN volumes v ON v.volume=p.volume
             WHERE p.volume=?1 AND p.root=?2 AND v.identity=?3 ORDER BY p.id DESC LIMIT 1
