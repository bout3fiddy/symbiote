SELECT json_array(id, json(record -> '$.run.account'))
FROM run
WHERE json_type(record, '$.run.search') = 'text' AND record -> '$.run.search' = ?1
ORDER BY id DESC LIMIT ?2
