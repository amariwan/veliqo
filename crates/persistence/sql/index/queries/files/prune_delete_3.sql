DELETE FROM access_profiles WHERE (volume, file) IN
                     (SELECT volume, file FROM access_profiles ORDER BY last_seen ASC LIMIT ?1)
