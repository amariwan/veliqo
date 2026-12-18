SELECT page, CASE WHEN length(payload) <= ?3 THEN payload ELSE NULL END FROM chunk_pages WHERE volume = ?1 AND file = ?2 ORDER BY page
