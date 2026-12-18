DELETE FROM discovery WHERE snapshot=?1 OR snapshot NOT IN (SELECT snapshot FROM control WHERE snapshot IS NOT NULL)
