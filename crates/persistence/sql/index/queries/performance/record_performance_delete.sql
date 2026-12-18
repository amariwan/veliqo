DELETE FROM performance_runs WHERE id =
             (SELECT id FROM performance_runs WHERE volume=?1 AND root=?2 ORDER BY id DESC LIMIT 1 OFFSET 16)
