SELECT enabled,paused,
          (SELECT count(*) FROM jobs WHERE state IN ('queued','retry')),
          (SELECT count(*) FROM jobs WHERE state='running'),
          (SELECT count(*) FROM jobs WHERE state='completed'),
          (SELECT count(*) FROM jobs WHERE state='failed'),
          (SELECT count(*) FROM jobs WHERE state='cancelled') FROM control WHERE singleton=1
