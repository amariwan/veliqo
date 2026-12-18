UPDATE control SET snapshot=?1,enabled=coalesce(?2,enabled) WHERE singleton=1
