WITH RECURSIVE numbers(n) AS (
    VALUES(1)
    UNION ALL SELECT n + 1 FROM numbers WHERE n < ?1
)
INSERT INTO files(volume, file, length, chunk_params, last_seen)
SELECT 1, CAST(printf('%016x', n) AS BLOB), 1, 1, 0 FROM numbers
