UPDATE priority_hints SET priority=?3,expires=?4
                 WHERE path=?1 AND snapshot=?2 AND (priority<>?3 OR expires<>?4)
