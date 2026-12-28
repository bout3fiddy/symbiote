found AS MATERIALIZED (
  SELECT
    bug.id, bug.run, bug.words, bug.state, bug.outcome, files.id AS look, files.parent AS of,
    bug.parent IS NULL AS is_other,
    coalesce(bug.outcome IN (
      'landed', 'refuted', 'unproven', 'duplicate', 'declined', 'no_finding'
    ), false) AS is_settled
  FROM line AS bug JOIN line AS files ON files.kind = 'files' AND files.id = coalesce(
    bug.parent, (SELECT record ->> '$.run.row' FROM run WHERE id = bug.body ->> '$.hunt')
  )
  WHERE bug.kind = 'bug'
),
bug AS (SELECT * FROM found WHERE NOT is_other),
twin AS (
  SELECT body ->> '$.formula.file' AS file, body ->> '$.formula.name' AS name FROM line
  WHERE kind = 'invariant' AND name IS NOT NULL GROUP BY file, name HAVING count(*) > 1
),
rule AS MATERIALIZED (
  SELECT
    rule.id, iif(rule.kind = 'bug', 0, rule.parent) AS parent, rule.words, rule.body,
    coalesce(rule.harm, 'critical') AS harm, rule.added_by, rule.added_ms, rule.outcome,
    rule.kind = 'invariant' AND (
      coalesce(rule.outcome, '') IN ('stale', 'declined')
      OR up.kind = 'behaviour' AND coalesce(up.outcome, '') IN ('stale', 'declined')
    ) AS is_dropped,
    rule.body ->> '$.harm' IS NOT NULL AND rule.body ->> '$.spans' IS NULL
      AND rule.added_by NOT IN ('agent', 'idle', 'symbiote') AS is_narrow,
    rule.id IN (SELECT of FROM bug WHERE NOT is_settled) AS is_open
  FROM line AS rule LEFT JOIN line AS up ON up.id = rule.parent
  WHERE rule.kind = 'invariant' AND (
      NOT is_dropped OR rule.id IN (SELECT of FROM bug) OR rule.body ->> '$.wrong' IS NOT NULL
      OR (rule.body ->> '$.formula.file', rule.body ->> '$.formula.name') IN twin
    )
    OR rule.kind = 'bug' AND rule.outcome IS NOT 'stale'
      AND rule.id IN (SELECT parent FROM line WHERE kind = 'files')
),
shown AS MATERIALIZED (
  SELECT * FROM rule ORDER BY is_open DESC, is_dropped, id DESC LIMIT ?1
),
look AS MATERIALIZED (
  SELECT
    place.id, place.parent AS of, place.body,
    place.same IN (SELECT same FROM miss WHERE is_full) AS is_seen,
    coalesce(place.outcome, '') IN ('declined', 'refuted', 'unproven', 'duplicate')
      OR place.same IN (SELECT same FROM miss) AS is_begun,
    place.state <> 'done'
      AND place.id NOT IN (SELECT look FROM bug WHERE NOT is_settled) AS is_left,
    iif(place.state = 'done', 2, place.state = 'waiting') AS turn
  FROM shown JOIN place ON place.parent = shown.id
  WHERE place.outcome IS NOT 'stale'
),
files AS MATERIALIZED (
  SELECT
    of, count(*) AS total, sum(is_seen) AS seen, sum(is_begun) AS begun, sum(is_left) AS open,
    json_group_array(json(file) ORDER BY nr) FILTER (WHERE nr <= ?2) AS listed
  FROM (
    SELECT
      look.of, min(file.value) AS file, min(is_seen) AS is_seen, min(is_begun) AS is_begun,
      max(is_left) AS is_left,
      row_number() OVER (
        PARTITION BY look.of ORDER BY min(turn), min(look.id), min(file.key)
      ) AS nr
    FROM look, json_each(look.body, '$.files') AS file
    GROUP BY look.of, file.value ->> '$.path'
  )
  GROUP BY of
),
behaviour AS MATERIALIZED (
  SELECT up.id, up.kind, up.words, up.body, coalesce(below.count, 0) AS invariants
  FROM line AS up
  LEFT JOIN (SELECT parent, count(*) AS count FROM rule GROUP BY parent) AS below
    ON below.parent = up.id
  WHERE below.count > 0 OR up.kind = 'behaviour'
    AND coalesce(up.outcome, '') NOT IN ('stale', 'declined')
),
filed AS MATERIALIZED (
  SELECT id, id AS book, NULL AS of_rule FROM book
  UNION ALL
  SELECT id, book, id FROM ruled
  UNION ALL
  SELECT cases.example, ruled.book, ruled.id FROM cases JOIN ruled ON ruled.id = cases.head
  WHERE cases.example IN (SELECT id FROM rule WHERE NOT is_dropped)
  UNION ALL
  SELECT id, body ->> '$.book', id FROM rule
  WHERE NOT is_dropped AND is_narrow AND id NOT IN (SELECT example FROM cases)
    AND body ->> '$.book' IN (SELECT id FROM book)
),
sight AS MATERIALIZED (
  SELECT filed.book, count(*) AS total, sum(place.state <> 'done') AS open
  FROM filed JOIN place ON place.parent = filed.id
  WHERE place.outcome IS NOT 'stale'
  GROUP BY filed.book
),
seen AS MATERIALIZED (
  SELECT
    filed.book, count(*) AS looks,
    count(DISTINCT filed.of_rule) AS begun
  FROM filed JOIN line AS done ON done.parent = filed.id
  WHERE done.kind = 'files' AND done.state = 'done'
    AND done.outcome NOT IN ('stale', 'interrupted')
  GROUP BY filed.book
),
catch AS MATERIALIZED (
  SELECT
    filed.book, sum(NOT bug.is_settled) AS open, sum(bug.outcome IS 'landed') AS fixed
  FROM filed JOIN bug ON bug.of = filed.id
  GROUP BY filed.book
),
size AS MATERIALIZED (
  SELECT book, count(DISTINCT of_rule) AS rules FROM filed GROUP BY book
)
SELECT json_object(
  'behaviours_total', (SELECT count(*) FROM behaviour),
  'behaviours', json((
    SELECT json_group_array(json_object(
      'id', id,
      'kind', kind,
      'words', words,
      'source', coalesce(body ->> '$.source', body ->> '$.path'),
      'quote', body ->> '$.quote',
      'invariants', invariants
    ))
    FROM (
      SELECT * FROM behaviour
      ORDER BY id IN (SELECT parent FROM shown) DESC, id DESC LIMIT 2 * ?1
    )
  )),
  'books', json((
    SELECT json_group_array(json_object(
      'id', id,
      'name', name,
      'words', words,
      'harm', harm,
      'outcome', outcome,
      'rules', size.rules,
      'rules_begun', coalesce(seen.begun, 0),
      'looks', coalesce(seen.looks, 0),
      'places', coalesce(sight.total, 0),
      'places_open', coalesce(sight.open, 0),
      'bugs_open', coalesce(catch.open, 0),
      'bugs_fixed', coalesce(catch.fixed, 0)
    ) ORDER BY id)
    FROM book JOIN size ON size.book = book.id
    LEFT JOIN sight ON sight.book = book.id LEFT JOIN seen ON seen.book = book.id
    LEFT JOIN catch ON catch.book = book.id
  )),
  'unfiled', (
    SELECT count(*) FROM rule
    WHERE NOT is_dropped AND is_narrow AND id NOT IN (SELECT id FROM filed)
  ),
  'invariants_total', (SELECT count(*) FROM rule),
  'invariants', json((
    SELECT json_group_array(json_object(
      'id', id,
      'behaviour', parent,
      'book', (SELECT book FROM filed WHERE id = rule.id AND of_rule IS NOT NULL),
      'case_of', (SELECT of_rule FROM filed WHERE id = rule.id AND of_rule <> filed.id),
      'examples', (SELECT count(*) FROM filed WHERE of_rule = rule.id AND id <> rule.id),
      'words', words,
      'harm', harm,
      'formula', body -> '$.formula',
      'spans', json(coalesce(body ->> '$.spans', '[]')),
      'added_by', added_by,
      'added_ms', added_ms,
      'outcome', outcome,
      'wrong', body ->> '$.wrong',
      'is_dropped', json(iif(is_dropped, 'true', 'false')),
      'files', json(coalesce(files.listed, '[]')),
      'files_total', coalesce(files.total, 0),
      'files_seen', coalesce(files.seen, 0),
      'files_begun', coalesce(files.begun, 0),
      'files_left', coalesce(files.open, 0),
      'looks_total', (
        SELECT count(*) FROM line
        WHERE parent = rule.id AND kind = 'files' AND state <> 'waiting'
      ),
      'looks', json((
        SELECT json_group_array(json_object(
          'id', id, 'run', run, 'state', state, 'outcome', outcome,
          'files', json_array_length(body, '$.files'), 'read', body ->> '$.read'
        ))
        FROM (
          SELECT id, run, state, outcome, body FROM line
          WHERE parent = rule.id AND kind = 'files' AND state <> 'waiting'
          ORDER BY run DESC, id DESC LIMIT ?2
        )
      )),
      'bugs_total', (SELECT count(*) FROM bug WHERE of = rule.id),
      'bugs', json((
        SELECT json_group_array(json_object(
          'id', id, 'look', look, 'run', run, 'words', words, 'state', state,
          'outcome', outcome,
          'is_settled', json(iif(is_settled, 'true', 'false')),
          'is_other', json(iif(is_other, 'true', 'false')), 'misread', (
            SELECT max(record ->> '$.meter.summary') FROM stage
            WHERE stage.run = one.run AND (record ->> '$.result' = 'wrong_invariant'
              OR one.outcome = 'disputed' AND record ->> '$.result' = 'sources_disagree')
          )
        ))
        FROM (
          SELECT * FROM found WHERE of = rule.id
          ORDER BY is_other, is_settled, id DESC LIMIT ?1
        ) AS one
      ))
    ))
    FROM shown AS rule LEFT JOIN files ON files.of = rule.id
  ))
)
