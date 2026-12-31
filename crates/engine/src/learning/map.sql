WITH files(path, folder, changes) AS MATERIALIZED (
    SELECT key, value ->> 0, value ->> 1 FROM json_each(?1)
), areas AS MATERIALIZED (
    SELECT path, path AS area, changes FROM files
    UNION ALL SELECT path, folder, changes FROM files WHERE folder IS NOT NULL
), hunts AS MATERIALIZED (
    SELECT r.id, r.record -> '$.run.search.files' AS files, r.record ->> '$.run.row' AS place,
        s.record ->> '$.started_ms' AS at_ms, s.record ->> '$.meter.model' AS model,
        s.record -> '$.meter.calls' AS calls, r.record ->> '$.run.target' AS target,
        r.record ->> '$.run.search' AS source, s.record ->> '$.result' AS result
    FROM run r JOIN stage s ON s.run = r.id
    WHERE r.id > (SELECT max(id) - ?2 FROM run) AND r.record ->> '$.run.base.branch' = ?3
        AND s.record ->> '$.action' = 'hunt' AND s.record ->> '$.duration_ms' IS NOT NULL
        AND s.record ->> '$.meter.model' IS NOT NULL
), searched(id, model, at_ms, path) AS (
    SELECT h.id, model, at_ms, f.key FROM hunts h, json_each(h.files) f
    UNION ALL SELECT h.id, model, at_ms, f.value ->> '$.path'
        FROM hunts h JOIN line l ON l.id = h.place AND l.kind = 'files',
            json_each(l.body,'$.files') f
        WHERE h.source IS NULL
    UNION ALL SELECT h.id, coalesce(c.value ->> '$.model', model), at_ms, p.value
        FROM hunts h, json_each(h.calls) c, json_each(c.value, '$.reads') p
    UNION ALL SELECT id, model, at_ms, target FROM hunts
        WHERE place IS NULL AND (source IS NULL OR result = 'found')
), looks AS (
    SELECT area, count(DISTINCT id) AS n, count(DISTINCT model) AS models, max(at_ms) AS last
    FROM areas JOIN searched USING(path) GROUP BY area
), returned_bugs AS (
    SELECT record ->> '$.run.bug' AS bug FROM run
    WHERE record ->> '$.version' = 1 AND record ->> '$.outcome' = 'landed'
        AND record ->> '$.run.bug' IS NOT NULL
        AND (id IN (SELECT value FROM json_each(?4))
            OR record ->> '$.landed_under' IN (SELECT value FROM json_each(?4)))
), findings AS (
    SELECT id, body, state, outcome, harm FROM line
    WHERE kind = 'bug' AND body ->> '$.claim' IS NOT NULL ORDER BY id DESC LIMIT ?2
), defects AS (
    SELECT area, coalesce(harm,'unknown') AS severity,
        coalesce(body ->> '$.claim.kind','bug') AS category,
        CASE WHEN id IN (SELECT bug FROM returned_bugs) THEN 'returned'
            WHEN outcome = 'landed' THEN 'repaired'
            WHEN state <> 'done' OR outcome IN ('no_repair','rejected','regression') THEN 'open'
            ELSE 'refused' END AS status, count(*) AS amount
    FROM areas JOIN findings ON path = body ->> '$.target'
    GROUP BY area, severity, category, status
), bugs AS (
    SELECT area, sum(amount) AS total, sum(amount) FILTER (WHERE severity='critical') AS critical,
        group_concat(printf('%s/%s/%s=%d', severity, category, status, amount),
            ' ' ORDER BY severity, category, status) AS detail
    FROM defects GROUP BY area
), summary AS (
    SELECT area, count(*) AS size, sum(changes) AS changed FROM areas GROUP BY area
), ranked AS (
    SELECT *, row_number() OVER (PARTITION BY total IS NULL, n IS NULL, area LIKE '%/'
        ORDER BY critical DESC, changed DESC, total DESC, size DESC, last, area) AS turn
    FROM summary LEFT JOIN bugs USING(area) LEFT JOIN looks USING(area)
), area_lines AS (
    SELECT 0 AS kind,
        row_number() OVER (ORDER BY turn, critical DESC, changed DESC, total DESC, area) AS ord,
        area || iif(size > 1, printf(' files=%d',size), '')
        || printf(' changes=%d ',changed)
        || iif(n IS NULL,'unsearched',printf('looks=%d models=%d last=%s',n,models,
            strftime('%Y-%m-%d', last / 1000, 'unixepoch')))
        || coalesce(' ' || detail,'') || char(10) AS line
    FROM ranked ORDER BY ord LIMIT ?2
), pair_raw(a, b, together) AS (
    SELECT value ->> 0, value ->> 1, value ->> 2 FROM json_each(?5)
), hunt_dirs AS MATERIALIZED (
    SELECT DISTINCT s.id, f.folder FROM searched s JOIN files f USING(path)
    WHERE f.folder IS NOT NULL
), pair_looks AS (
    SELECT p.a, p.b, p.together, count(DISTINCT d2.id) AS looked
    FROM pair_raw p
    LEFT JOIN hunt_dirs d1 ON d1.folder = p.a
    LEFT JOIN hunt_dirs d2 ON d2.id = d1.id AND d2.folder = p.b
    GROUP BY p.a, p.b, p.together
), pair_lines AS (
    SELECT 1 AS kind, row_number() OVER (ORDER BY looked = 0 DESC, together DESC, a, b) AS ord,
        printf('interface %s <-> %s together=%d %s', a, b, together,
            iif(looked = 0, 'unsearched', printf('looks=%d', looked))) || char(10) AS line
    FROM pair_looks ORDER BY ord LIMIT ?6
)
SELECT json_array(kind, line) FROM (
    SELECT kind, ord, line FROM area_lines
    UNION ALL SELECT kind, ord, line FROM pair_lines
) ORDER BY kind, ord
