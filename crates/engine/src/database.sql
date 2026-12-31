PRAGMA journal_mode = WAL;
BEGIN;

CREATE TABLE IF NOT EXISTS spell (
  ended_ms INTEGER NOT NULL,
  slot INTEGER NOT NULL,
  pool INTEGER NOT NULL,
  busy_ms INTEGER NOT NULL,
  units INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS spell_ended ON spell (ended_ms);

CREATE TABLE baseline (
  key TEXT PRIMARY KEY CHECK (key <> ''),
  failures TEXT NOT NULL CHECK (json_type(failures) = 'array')
) STRICT;

CREATE TRIGGER baseline_kept AFTER INSERT ON baseline
BEGIN
  DELETE FROM baseline WHERE rowid NOT IN (SELECT rowid FROM baseline ORDER BY rowid DESC LIMIT 20);
END;

CREATE TABLE run (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  proof TEXT CHECK (json_valid(proof)),
  written INTEGER NOT NULL UNIQUE
) STRICT;

CREATE INDEX run_bug ON run (record ->> '$.run.bug');
CREATE INDEX run_started ON run (record ->> '$.started_ms');
CREATE INDEX run_row ON run (record ->> '$.run.row');
CREATE INDEX run_fingerprint ON run (record ->> '$.fingerprint');
CREATE INDEX run_open ON run (id) WHERE record ->> '$.outcome' IS NULL;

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
  takes INTEGER NOT NULL DEFAULT 0 CHECK (takes >= tries),
  misses INTEGER NOT NULL DEFAULT 0 CHECK (misses >= 0),
  after_ms INTEGER NOT NULL DEFAULT 0 CHECK (after_ms >= 0),
  harm TEXT AS (coalesce(body ->> '$.harm', body ->> '$.claim.severity')),
  record TEXT AS (
    json_object(
      'id', id, 'kind', kind, 'parent', parent, 'words', words, 'body', json(body),
      'added_by', added_by, 'added_ms', added_ms, 'state', state, 'outcome', outcome,
      'run', run, 'tries', tries, 'takes', takes, 'after_ms', after_ms
    )
  ),
  CHECK ((state = 'done') = (outcome IS NOT NULL)),
  CHECK (state <> 'taken' OR run IS NOT NULL)
) STRICT;

CREATE INDEX line_state ON line (kind, state);
CREATE INDEX line_mark ON line (kind, state, outcome, tries, run) WHERE tries >= 0;
CREATE INDEX line_parent ON line (parent);
CREATE UNIQUE INDEX line_same ON line (kind, same)
WHERE state <> 'done' OR kind NOT IN ('bug', 'files') AND outcome <> 'stale';

CREATE VIEW place AS
SELECT max(id) AS id, parent, same, body, state, outcome, run, record FROM line
WHERE kind = 'files'
GROUP BY parent, (
  SELECT group_concat(path)
  FROM (SELECT value ->> '$.path' AS path FROM json_each(body, '$.files') ORDER BY path)
);

CREATE VIEW miss AS
SELECT id, same, coalesce(body ->> '$.read' >= json_array_length(body, '$.files'), false) AS is_full
FROM line WHERE kind = 'files' AND outcome = 'no_finding';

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

CREATE TABLE talk (
  run INTEGER NOT NULL REFERENCES run (id),
  who TEXT NOT NULL CHECK (who <> ''),
  step TEXT NOT NULL CHECK (step <> ''),
  record TEXT NOT NULL CHECK (json_type(record) = 'object'),
  PRIMARY KEY (run, who)
) STRICT;

CREATE INDEX stage_open ON stage (run) WHERE record ->> '$.duration_ms' IS NULL;
CREATE INDEX attempt_open ON attempt (run) WHERE record ->> '$.duration_ms' IS NULL;

CREATE VIEW working AS
SELECT run AS id, record ->> '$.action' AS action FROM stage
WHERE record ->> '$.duration_ms' IS NULL;

CREATE VIEW unfinished AS
SELECT run.id, cut_offs, after_ms, next.record FROM next JOIN run ON run.id = next.run
WHERE run.record ->> '$.outcome' IS NULL AND run.id NOT IN (SELECT id FROM working);

CREATE VIEW looked AS
SELECT look.same, stage.record ->> '$.meter.model' AS model
FROM run
LEFT JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
JOIN line AS look ON look.id = coalesce(bug.parent, run.record ->> '$.run.row')
JOIN stage ON stage.run = run.id
WHERE look.kind = 'files' AND stage.record ->> '$.action' = 'hunt' AND model IS NOT NULL
  AND (
    run.record ->> '$.outcome' <> 'interrupted'
    OR bug.id IS NOT NULL OR look.outcome = 'interrupted'
    OR run.id IN (SELECT body ->> '$.hunt' FROM line WHERE kind = 'bug')
  );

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

PRAGMA user_version = 16;
COMMIT;
