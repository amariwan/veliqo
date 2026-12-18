SELECT (SELECT value FROM meta WHERE key = 'chunk_params'),
       (SELECT value FROM meta WHERE key = 'chunk_params_mixed')
