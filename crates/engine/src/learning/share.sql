WITH recent AS MATERIALIZED (
    SELECT id, record -> '$.run.search' = ?1 AS own, record ->> '$.run.bug' AS bug,
        record ->> '$.feedback' AS feedback
    FROM run WHERE id > (SELECT max(id) - ?2 FROM run) OR record ->> '$.finished_ms' >= ?3
        OR record ->> '$.outcome' IS NULL
), steps AS (
    SELECT run, record, 1 AS current FROM stage WHERE run IN (SELECT id FROM recent)
    UNION ALL SELECT run, record, 0 FROM attempt WHERE run IN (SELECT id FROM recent)
), paid AS MATERIALIZED (
    SELECT run, current, record ->> '$.action' AS job, record ->> '$.result' AS result,
        record ->> '$.started_ms' AS start, record ->> '$.duration_ms' AS duration,
        record -> '$.meter' AS meter FROM steps
), confirmed AS (
    SELECT coalesce(l.body ->> '$.hunt', paid.run) AS hunt, min(start + duration) AS judged,
        meter ->> '$.severity' AS grade FROM paid
    JOIN recent r ON r.id = paid.run LEFT JOIN line l ON l.id = bug
    WHERE current AND job = 'judge' AND result = 'approved' AND bug IS NOT NULL
        AND bug NOT IN (SELECT bug FROM recent WHERE feedback = 'false-positive' AND bug IS NOT NULL)
        AND paid.run IN (SELECT run FROM paid
            WHERE current AND job = 'prove' AND result = 'reproduced')
        AND coalesce(l.body ->> '$.hunt', paid.run) IN (SELECT id FROM recent WHERE own)
    GROUP BY bug
), bills AS MATERIALIZED (
    SELECT run, coalesce(c.value ->> '$.started_ms', start) AS at_ms,
        coalesce(c.value ->> '$.estimated_nano_usd', 0) AS cost, own AND job = 'hunt' AS used
    FROM paid JOIN recent ON recent.id = run,
        json_each(CASE WHEN json_array_length(meter,'$.calls') > 0
        THEN meter -> '$.calls' ELSE json_array(json(meter)) END) c
), events(at_ms, cost, spent, dry, grade) AS (
    SELECT at_ms, cost, iif(used, cost, 0), NULL, NULL FROM bills
    UNION ALL SELECT max(at_ms), 0, 0, sum(cost), NULL FROM bills
        WHERE used AND run NOT IN (SELECT hunt FROM confirmed WHERE json_quote(grade) = ?6)
        GROUP BY run
    UNION ALL SELECT judged, 0, 0, 0, grade FROM confirmed
    UNION ALL SELECT ?4, 0, 0, 0, NULL
), balance AS (
    SELECT at_ms, sum(cost) OVER period AS total, sum(spent) OVER period AS used, dry, grade
    FROM events WHERE at_ms <= ?4
    WINDOW period AS (ORDER BY at_ms RANGE BETWEEN ?5 PRECEDING AND CURRENT ROW)
)
SELECT json_array(total, used, dry, grade) FROM balance WHERE dry IS NOT NULL
ORDER BY at_ms, grade
