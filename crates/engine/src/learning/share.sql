SELECT json_array(id, coalesce(record ->> '$.finished_ms', record ->> '$.started_ms'))
FROM run
WHERE json_type(record, '$.run.search') = 'text'
    AND record -> '$.run.search' = ?1
    AND (record ->> '$.started_ms' > ?2 OR record ->> '$.finished_ms' > ?2
        OR record ->> '$.finished_ms' IS NULL)
ORDER BY id DESC LIMIT ?3
