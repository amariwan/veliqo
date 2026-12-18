SELECT EXISTS(SELECT 1 FROM discovery WHERE snapshot=?1 AND pending=1)
