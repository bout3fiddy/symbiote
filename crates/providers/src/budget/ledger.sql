PRAGMA journal_mode = WAL;
BEGIN;

CREATE TABLE account (
  key TEXT PRIMARY KEY CHECK (key <> ''),
  record TEXT NOT NULL CHECK (json_type(record) = 'object')
) STRICT;

CREATE TABLE request (
  id INTEGER PRIMARY KEY CHECK (id > 0),
  key TEXT NOT NULL CHECK (key <> ''),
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
  entered INTEGER NOT NULL DEFAULT 0 CHECK (entered IN (0, 1)),
  nano_usd INTEGER AS (coalesce(charge ->> '$.answered', charge ->> '$.listed.nano_usd')),
  listed TEXT AS (charge ->> '$.listed.id'),
  CHECK ((project IS NULL) = (run IS NULL) AND (run IS NULL) = (attempt IS NULL)),
  CHECK ((charge IS NULL) = (settled_ms IS NULL)),
  CHECK (charge IS NULL OR ended_ms IS NOT NULL),
  CHECK (charge IS NOT NULL OR NOT entered)
) STRICT;

CREATE UNIQUE INDEX request_listed ON request (listed);
CREATE INDEX request_open ON request (id) WHERE charge IS NULL;
CREATE INDEX request_near ON request (key, model, at_ms);
CREATE INDEX request_own ON request (project, run, id);
CREATE INDEX request_paid ON request (project, run, id)
WHERE charge IS NOT NULL AND NOT entered;

PRAGMA user_version = 3;
COMMIT;
