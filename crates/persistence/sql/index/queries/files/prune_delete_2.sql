DELETE FROM access_profiles WHERE (volume, file) IN
                     (SELECT volume, file FROM access_profiles ORDER BY last_seen DESC
                      LIMIT -1 OFFSET ?1)
