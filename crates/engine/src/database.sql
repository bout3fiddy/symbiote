PRAGMA journal_mode = WAL;
BEGIN;

CREATE TABLE state (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  record TEXT NOT NULL CHECK (json_valid(record))
) STRICT;

CREATE TABLE bug (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  words TEXT CHECK (length(words) <= 2000 AND trim(words, char(9, 10, 13, 32)) <> ''),
  target TEXT CHECK (target <> ''),
  runtime TEXT CHECK (runtime <> ''),
  claim TEXT CHECK (json_type(claim) = 'object'),
  finder TEXT CHECK (finder <> ''),
  undo TEXT CHECK (json_type(undo) = 'object'),
  added_ms INTEGER NOT NULL DEFAULT (1000 * unixepoch()) CHECK (added_ms >= 0),
  closed TEXT CHECK (closed <> ''),
  same TEXT NOT NULL AS (
    json_array(
      words, target, undo, claim ->> '$.probe',
      iif(claim ->> '$.existing' IS NULL, NULL, claim ->> '$.title')
    )
  ),
  CHECK (coalesce(words, claim) IS NOT NULL),
  CHECK (claim IS NULL OR target IS NOT NULL AND runtime IS NOT NULL)
) STRICT;

CREATE UNIQUE INDEX bug_open ON bug (same) WHERE closed IS NULL;

CREATE TABLE run (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  proof TEXT CHECK (json_valid(proof)),
  written INTEGER NOT NULL UNIQUE
) STRICT;

CREATE INDEX run_bug ON run (record ->> '$.run.bug');

CREATE TABLE line (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  kind TEXT NOT NULL CHECK (
    kind IN ('project', 'behaviour', 'invariant', 'files', 'bug', 'proof', 'fix', 'approval')
  ),
  parent INTEGER REFERENCES line (id) CHECK (parent < id),
  words TEXT NOT NULL CHECK (
    length(words) <= 2000 AND trim(words, char(9, 10, 13, 32)) <> ''
  ),
  body TEXT NOT NULL CHECK (json_type(body) = 'object'),
  same TEXT NOT NULL CHECK (same <> ''),
  added_by TEXT NOT NULL CHECK (added_by <> ''),
  added_ms INTEGER NOT NULL DEFAULT (1000 * unixepoch()) CHECK (added_ms >= 0),
  state TEXT NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'taken', 'done')),
  outcome TEXT CHECK (outcome <> ''),
  run INTEGER REFERENCES run (id),
  tries INTEGER NOT NULL DEFAULT 0 CHECK (tries >= 0),
  after_ms INTEGER NOT NULL DEFAULT 0 CHECK (after_ms >= 0),
  harm TEXT AS (coalesce(body ->> '$.harm', body ->> '$.claim.severity')),
  record TEXT AS (
    json_object(
      'id', id, 'kind', kind, 'parent', parent, 'words', words, 'body', json(body),
      'added_by', added_by, 'added_ms', added_ms, 'state', state, 'outcome', outcome,
      'run', run, 'tries', tries, 'after_ms', after_ms
    )
  ),
  CHECK ((state = 'done') = (outcome IS NOT NULL)),
  CHECK (state <> 'taken' OR run IS NOT NULL)
) STRICT;

CREATE INDEX line_state ON line (kind, state);
CREATE INDEX line_parent ON line (parent);
CREATE UNIQUE INDEX line_same ON line (kind, same)
WHERE state <> 'done' OR kind <> 'bug' AND outcome <> 'stale';

CREATE TABLE stage (
  run INTEGER NOT NULL REFERENCES run (id),
  nr INTEGER NOT NULL CHECK (nr >= 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (run, nr)
) STRICT;

CREATE TABLE attempt (
  run INTEGER NOT NULL REFERENCES run (id),
  nr INTEGER NOT NULL CHECK (nr >= 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (run, nr)
) STRICT;

CREATE TABLE next (
  run INTEGER PRIMARY KEY REFERENCES run (id),
  cut_offs INTEGER NOT NULL DEFAULT 0 CHECK (cut_offs >= 0),
  after_ms INTEGER NOT NULL DEFAULT 0 CHECK (after_ms >= 0),
  record TEXT NOT NULL CHECK (json_type(record) = 'object')
) STRICT;

CREATE VIEW bugs AS
SELECT
  bug.*,
  CASE WHEN words IS NOT NULL THEN 'report' WHEN undo IS NOT NULL THEN 'redo' ELSE 'find' END AS kind,
  (SELECT count(*) FROM run WHERE record ->> '$.run.bug' = bug.id) AS tries,
  EXISTS (
    SELECT 1 FROM run
    WHERE record ->> '$.run.bug' = bug.id
      AND coalesce(record ->> '$.outcome', 'ready') = 'ready'
  ) AS is_held,
  json_object(
    'id', id, 'words', words, 'target', target, 'runtime', runtime, 'claim', json(claim),
    'finder', finder, 'undo', json(undo), 'added_ms', added_ms, 'closed', closed
  ) AS record
FROM bug;

CREATE VIEW unfinished AS
SELECT run.id, cut_offs, after_ms, next.record FROM next JOIN run ON run.id = next.run
WHERE run.record ->> '$.outcome' IS NULL
  AND run.id NOT IN (SELECT value ->> '$.id' FROM state, json_each(state.record, '$.jobs'));

CREATE VIEW trace AS
SELECT
  id,
  json_set(
    record,
    '$.stages', json((
      SELECT json_group_array(json(record))
      FROM (SELECT record FROM stage WHERE run = run.id ORDER BY nr)
    )),
    '$.prior_attempts', json((
      SELECT json_group_array(json(record))
      FROM (SELECT record FROM attempt WHERE run = run.id ORDER BY nr)
    ))
  ) AS record,
  proof,
  written
FROM run;

CREATE TRIGGER trace_saved INSTEAD OF INSERT ON trace
BEGIN
  INSERT INTO run
  SELECT
    new.record ->> '$.run.id',
    json_remove(new.record, '$.stages', '$.prior_attempts'),
    new.proof,
    coalesce(max(written), 0) + 1
  FROM run
  WHERE true
  ON CONFLICT (id) DO UPDATE SET
    record = excluded.record,
    proof = coalesce(excluded.proof, proof),
    written = excluded.written;
  DELETE FROM stage WHERE run = new.record ->> '$.run.id';
  INSERT INTO stage
  SELECT new.record ->> '$.run.id', key, value
  FROM json_each(new.record, '$.stages');
  DELETE FROM attempt WHERE run = new.record ->> '$.run.id';
  INSERT INTO attempt
  SELECT new.record ->> '$.run.id', key, value
  FROM json_each(new.record, '$.prior_attempts');
END;

PRAGMA user_version = 5;
COMMIT;
