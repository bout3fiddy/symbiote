PRAGMA journal_mode = WAL;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS state (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  record TEXT NOT NULL CHECK (json_valid(record))
) STRICT;

CREATE TABLE IF NOT EXISTS bug (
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

CREATE UNIQUE INDEX IF NOT EXISTS bug_open ON bug (same) WHERE closed IS NULL;

CREATE TABLE IF NOT EXISTS run (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  proof TEXT CHECK (json_valid(proof)),
  written INTEGER NOT NULL UNIQUE
) STRICT;

CREATE INDEX IF NOT EXISTS run_bug ON run (record ->> '$.run.bug');

CREATE TABLE IF NOT EXISTS stage (
  run INTEGER NOT NULL REFERENCES run (id),
  nr INTEGER NOT NULL CHECK (nr >= 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (run, nr)
) STRICT;

CREATE TABLE IF NOT EXISTS attempt (
  run INTEGER NOT NULL REFERENCES run (id),
  nr INTEGER NOT NULL CHECK (nr >= 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (run, nr)
) STRICT;

CREATE TABLE IF NOT EXISTS next (
  run INTEGER PRIMARY KEY REFERENCES run (id),
  cut_offs INTEGER NOT NULL DEFAULT 0 CHECK (cut_offs >= 0),
  after_ms INTEGER NOT NULL DEFAULT 0 CHECK (after_ms >= 0),
  record TEXT NOT NULL CHECK (json_type(record) = 'object')
) STRICT;

INSERT INTO attempt
SELECT run.id, key, value FROM run, json_each(run.record, '$.prior_attempts');
UPDATE run SET record = json_remove(record, '$.prior_attempts')
WHERE json_type(record, '$.prior_attempts') IS NOT NULL;
UPDATE state SET record = json_remove(record, '$.active');

DROP VIEW IF EXISTS bugs;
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

DROP VIEW IF EXISTS unfinished;
CREATE VIEW unfinished AS
SELECT run.id, cut_offs, after_ms, next.record FROM next JOIN run ON run.id = next.run
WHERE run.record ->> '$.outcome' IS NULL
  AND run.id NOT IN (SELECT value ->> '$.id' FROM state, json_each(state.record, '$.jobs'));

DROP VIEW IF EXISTS trace;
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

PRAGMA user_version = 4;
COMMIT;
