PRAGMA journal_mode = WAL;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS account (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  record TEXT NOT NULL CHECK (json_type(record) = 'object')
) STRICT;

CREATE TABLE IF NOT EXISTS request (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  project TEXT CHECK (project <> ''),
  run INTEGER CHECK (run > 0),
  attempt INTEGER CHECK (attempt > 0),
  model TEXT NOT NULL CHECK (model <> ''),
  refusals INTEGER NOT NULL CHECK (refusals >= 0),
  at_ms INTEGER NOT NULL CHECK (at_ms >= 0),
  closes_ms INTEGER NOT NULL CHECK (closes_ms >= 0),
  ended_ms INTEGER CHECK (ended_ms >= 0),
  next_ms INTEGER CHECK (next_ms >= 0),
  settled_ms INTEGER CHECK (settled_ms >= 0),
  charge TEXT CHECK (json_valid(charge)),
  nano_usd INTEGER AS (coalesce(charge ->> '$.answered', charge ->> '$.listed.nano_usd')),
  listed TEXT AS (charge ->> '$.listed.id'),
  CHECK ((project IS NULL) = (run IS NULL) AND (run IS NULL) = (attempt IS NULL)),
  CHECK ((charge IS NULL) = (settled_ms IS NULL)),
  CHECK (charge IS NULL OR ended_ms IS NOT NULL)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS request_listed ON request (listed);
CREATE INDEX IF NOT EXISTS request_open ON request (id) WHERE charge IS NULL;
CREATE INDEX IF NOT EXISTS request_near ON request (model, at_ms);

PRAGMA user_version = 1;
COMMIT;
