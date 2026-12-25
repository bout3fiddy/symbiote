WITH bug AS MATERIALIZED (
  SELECT
    bug.id, bug.run, bug.words, bug.state, bug.outcome, files.parent AS of,
    coalesce(bug.outcome IN (
      'landed', 'refuted', 'unproven', 'duplicate', 'declined', 'no_finding'
    ), false) AS is_settled
  FROM line AS bug JOIN line AS files ON files.id = bug.parent AND files.kind = 'files'
  WHERE bug.kind = 'bug'
),
rule AS MATERIALIZED (
  SELECT
    rule.id, rule.parent, rule.words, rule.body, rule.harm, rule.added_by, rule.added_ms,
    rule.outcome,
    coalesce(rule.outcome, '') IN ('stale', 'declined')
      OR up.kind = 'behaviour' AND coalesce(up.outcome, '') IN ('stale', 'declined') AS is_dropped,
    rule.id IN (SELECT of FROM bug WHERE NOT is_settled) AS is_open
  FROM line AS rule LEFT JOIN line AS up ON up.id = rule.parent
  WHERE rule.kind = 'invariant' AND (is_open OR NOT is_dropped)
),
shown AS MATERIALIZED (SELECT * FROM rule ORDER BY is_open DESC, id DESC LIMIT ?1),
behaviour AS MATERIALIZED (
  SELECT up.id, up.kind, up.words, up.body, coalesce(below.count, 0) AS invariants
  FROM line AS up
  LEFT JOIN (SELECT parent, count(*) AS count FROM rule GROUP BY parent) AS below
    ON below.parent = up.id
  WHERE below.count > 0 OR up.kind = 'behaviour'
    AND coalesce(up.outcome, '') NOT IN ('stale', 'declined')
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
  'invariants_total', (SELECT count(*) FROM rule),
  'invariants', json((
    SELECT json_group_array(json_object(
      'id', id,
      'behaviour', parent,
      'words', words,
      'harm', harm,
      'formula', body -> '$.formula',
      'added_by', added_by,
      'added_ms', added_ms,
      'outcome', outcome,
      'is_dropped', json(iif(is_dropped, 'true', 'false')),
      'files', json(coalesce((
        SELECT body ->> '$.files' FROM line
        WHERE parent = rule.id AND kind = 'files' ORDER BY id DESC LIMIT 1
      ), '[]')),
      'looks_total', (SELECT count(*) FROM line WHERE parent = rule.id AND kind = 'files'),
      'looks', json((
        SELECT json_group_array(json_object(
          'run', run, 'state', state, 'outcome', outcome,
          'files', json_array_length(body, '$.files'), 'read', body ->> '$.read'
        ))
        FROM (
          SELECT run, state, outcome, body FROM line
          WHERE parent = rule.id AND kind = 'files' ORDER BY id DESC LIMIT ?1
        )
      )),
      'bugs_total', (SELECT count(*) FROM bug WHERE of = rule.id),
      'bugs', json((
        SELECT json_group_array(json_object(
          'id', id, 'run', run, 'words', words, 'state', state, 'outcome', outcome,
          'is_settled', json(iif(is_settled, 'true', 'false'))
        ))
        FROM (SELECT * FROM bug WHERE of = rule.id ORDER BY is_settled, id DESC LIMIT ?1)
      ))
    ))
    FROM shown AS rule
  ))
)
