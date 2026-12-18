SELECT j.cancel OR c.paused OR NOT c.enabled FROM jobs j CROSS JOIN control c
          WHERE j.id=?1 AND c.singleton=1
