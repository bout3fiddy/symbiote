PRAGMA journal_mode = WAL;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS state (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  record TEXT NOT NULL CHECK (json_valid(record))
) STRICT;

CREATE TABLE IF NOT EXISTS run (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  proof TEXT CHECK (json_valid(proof)),
  written INTEGER NOT NULL UNIQUE
) STRICT;

CREATE TABLE IF NOT EXISTS stage (
  run INTEGER NOT NULL REFERENCES run (id),
  nr INTEGER NOT NULL CHECK (nr >= 0),
  record TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (run, nr)
) STRICT;

CREATE VIEW IF NOT EXISTS trace AS
SELECT
  id,
  json_set(record, '$.stages', json((
    SELECT json_group_array(json(record))
    FROM (SELECT record FROM stage WHERE run = run.id ORDER BY nr)
  ))) AS record,
  proof,
  written
FROM run;

CREATE TRIGGER IF NOT EXISTS trace_saved INSTEAD OF INSERT ON trace
BEGIN
  INSERT INTO run
  SELECT
    new.record ->> '$.run.id',
    json_remove(new.record, '$.stages'),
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
END;

PRAGMA user_version = 1;
COMMIT;
