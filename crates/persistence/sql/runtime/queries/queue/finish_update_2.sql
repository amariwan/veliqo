UPDATE jobs SET state='cancelled',error='superseded by pending job'
                WHERE id=?1 AND state='running'
