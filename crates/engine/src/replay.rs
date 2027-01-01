use crate::database::Saving;
use crate::{Base, Plan, Repo, Runtime, Sheet, Shown, Snapshot, now_ms};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use symbiote_core::pace::DAY_MS;
use symbiote_core::{Edit, Reply, Step};

const TEST_BYTES_MAX: usize = 8 * 1024;
const DRAFT_BYTES_MAX: usize = 256 * 1024;
const WAIT_MS: u64 = 14 * DAY_MS;
const KEEP_MS: u64 = 60 * DAY_MS;
const DUE_TRY_MAX: usize = 32;
pub const SKIP_MAX: usize = 64;
const SCAN_ROWS_MAX: usize = 256;
const _: () = {
    assert!(TEST_BYTES_MAX > 0);
    assert!(TEST_BYTES_MAX < DRAFT_BYTES_MAX);
    assert!(WAIT_MS < KEEP_MS);
    assert!(DUE_TRY_MAX > 0);
    assert!(SKIP_MAX > 0);
    assert!(SKIP_MAX < SCAN_ROWS_MAX);
};

pub type Key = (u64, u64, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Truth {
    Pass,
    Fail,
    Open,
}

impl Truth {
    pub fn as_str(self) -> &'static str {
        let word = match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Open => "open",
        };
        assert!(!word.is_empty());
        assert!(word.is_ascii());
        word
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub refused: Option<Truth>,
    pub landed: Option<Truth>,
    pub base: Option<Truth>,
    pub why: Option<&'static str>,
}

pub struct Due {
    pub run: u64,
    pub at_ms: u64,
    pub nr: usize,
    pub target: String,
    pub test: String,
    pub draft: Edit,
    pub landed_run: u64,
    pub landed: Edit,
    pub plan: Plan,
    pub snapshot: Snapshot,
}

impl Due {
    pub fn key(&self) -> Key {
        assert!(self.run > 0);
        assert!(self.at_ms > 0);
        (self.run, self.at_ms, self.nr)
    }
}

struct CandidateRow {
    run: u64,
    at_ms: u64,
    nr: usize,
    target: String,
    test: String,
    draft: String,
    landed_run: u64,
    base: Option<String>,
    runtime: Option<String>,
    landed: Option<String>,
}

pub fn own_test(diff: &str, probe: &str, nr: usize) -> Option<String> {
    assert!(!probe.is_empty());
    let sections: Vec<&str> = diff
        .split("\ndiff --git ")
        .enumerate()
        .map(|(at, part)| {
            if at == 0 {
                part.strip_prefix("diff --git ").unwrap_or("")
            } else {
                part
            }
        })
        .collect();
    let review = format!("{probe}.review.{nr}");
    let numbered = format!("{probe}.{nr}");
    let mut targets = vec![review.as_str(), numbered.as_str()];
    if nr == 0 {
        targets.push(probe);
    }
    let body = targets
        .into_iter()
        .find_map(|wanted| sections.iter().find_map(|sec| section_body(sec, wanted)))?;
    assert!(!body.trim().is_empty());
    assert!(body.len() <= TEST_BYTES_MAX);
    Some(body)
}

fn section_body(section: &str, wanted: &str) -> Option<String> {
    assert!(!wanted.is_empty());
    let (head, rest) = section.split_once("\n@@ ")?;
    if rest.contains("\n@@ ") {
        return None;
    }
    let mut header = head.lines();
    if header.next()? != format!("a/{wanted} b/{wanted}") {
        return None;
    }
    let has_new = head.lines().any(|line| line == "new file mode 100644");
    let has_null = head.lines().any(|line| line == "--- /dev/null");
    let has_to = head.lines().any(|line| line == format!("+++ b/{wanted}"));
    if !has_new || !has_null || !has_to {
        return None;
    }
    let (hunk_head, body_raw) = rest.split_once('\n')?;
    if !hunk_head.starts_with("-0,0 +") || !hunk_head.contains(" @@") {
        return None;
    }
    let body = added_lines(body_raw)?;
    assert!(!body.trim().is_empty());
    Some(body)
}

fn added_lines(raw: &str) -> Option<String> {
    assert!(!raw.is_empty());
    let mut body = String::new();
    let mut lines = raw.lines().peekable();
    let mut has_line = false;
    while let Some(line) = lines.next() {
        if let Some(added) = line.strip_prefix('+') {
            if has_line {
                body.push('\n');
            }
            body.push_str(added);
            has_line = true;
        } else if line == "\\ No newline at end of file" {
            if !has_line || lines.peek().is_some() {
                return None;
            }
            let ok =
                !body.trim().is_empty() && !body.contains('\0') && body.len() <= TEST_BYTES_MAX;
            assert!(!ok || !body.is_empty());
            return ok.then_some(body);
        } else {
            return None;
        }
    }
    if has_line {
        body.push('\n');
    }
    let ok = !body.trim().is_empty() && !body.contains('\0') && body.len() <= TEST_BYTES_MAX;
    assert!(!ok || !body.is_empty());
    ok.then_some(body)
}

pub(crate) fn keep(
    db: &Saving<'_>,
    run: u64,
    (plan, probe): (&Plan, &str),
    step: &Step,
    (reply, sheet): (&Reply, &Sheet),
) -> Result<()> {
    assert!(run > 0);
    assert!(!probe.is_empty());
    let Step::Review(fix) = step else {
        return Ok(());
    };
    if plan.update.is_some() || plan.undo.is_some() {
        return Ok(());
    }
    let total = fix.proof.rest.len() + 1;
    let mut numbers = match reply {
        Reply::Review(false) => (0..total).collect::<Vec<_>>(),
        Reply::Parted { refused, .. } => refused.clone(),
        _ => return Ok(()),
    };
    numbers.retain(|nr| sheet.unreal.iter().all(|(bad, _)| bad != nr));
    assert!(numbers.iter().all(|nr| *nr < total));
    if numbers.is_empty() {
        return Ok(());
    }
    let Some(at_ms) = pending_started(db, run)? else {
        return Ok(());
    };
    let now = now_ms()?;
    let draft = serde_json::to_string(&fix.edit)?;
    for nr in numbers {
        let member = if nr == 0 {
            run
        } else {
            fix.proof.rest[nr - 1].run
        };
        let Some(bug) = bug_of(db, member)? else {
            continue;
        };
        let reason = sheet
            .reasons
            .get(nr)
            .map(Option::as_deref)
            .unwrap_or(sheet.meter.reason.as_deref())
            .unwrap_or("");
        let saved = save_row(
            db,
            (run, at_ms, nr, bug),
            (&plan.target, reason, probe),
            (&draft, now, sheet.shown.get(&nr)),
        )?;
        assert_eq!(saved, 1);
    }
    expire(db, now)
}

fn pending_started(db: &Saving<'_>, run: u64) -> Result<Option<u64>> {
    assert!(run > 0);
    let sql = "SELECT CASE WHEN record ->> '$.duration_ms' IS NULL
        THEN record ->> '$.started_ms' END
        FROM stage WHERE run = ?1 ORDER BY nr DESC LIMIT 1";
    let started: Option<Option<u64>> = db.query_row(sql, [run], |row| row.get(0)).optional()?;
    let started = started.flatten();
    assert!(started.is_none_or(|at| at > 0));
    Ok(started)
}

fn bug_of(db: &Saving<'_>, run: u64) -> Result<Option<u64>> {
    assert!(run > 0);
    let sql = "SELECT record ->> '$.run.bug' FROM run WHERE id = ?1";
    let bug: Option<Option<u64>> = db.query_row(sql, [run], |row| row.get(0)).optional()?;
    let bug = bug.flatten();
    assert!(bug.is_none_or(|id| id > 0));
    Ok(bug)
}

fn save_row(
    db: &Saving<'_>,
    (run, at_ms, nr, bug): (u64, u64, usize, u64),
    (target, reason, probe): (&str, &str, &str),
    (draft, now, shown): (&str, u64, Option<&Shown>),
) -> Result<usize> {
    assert!(at_ms > 0 && bug > 0);
    let raw = shown.map_or(&[][..], |shown| shown.tests.as_slice());
    let test = raw.iter().find_map(|diff| own_test(diff, probe, nr));
    assert!(
        test.as_ref()
            .is_none_or(|body| !body.trim().is_empty() && body.len() <= TEST_BYTES_MAX)
    );
    let (stored_draft, why, done_ms) = match (&test, raw.is_empty()) {
        (None, true) => (None, Some("no_test"), Some(now)),
        (None, false) => (None, Some("not_replayable"), Some(now)),
        (Some(_), _) if draft.len() > DRAFT_BYTES_MAX => (None, Some("large"), Some(now)),
        (Some(_), _) => (Some(draft), None, None),
    };
    let sql = "INSERT INTO replay
        (run, at_ms, nr, bug, target, reason, test, draft, why, done_ms)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";
    Ok(db.execute(
        sql,
        (
            run,
            at_ms,
            nr,
            bug,
            target,
            reason,
            test.as_deref(),
            stored_draft,
            why,
            done_ms,
        ),
    )?)
}

fn expire(db: &Saving<'_>, now: u64) -> Result<()> {
    assert!(now > 0);
    let stale = now.saturating_sub(WAIT_MS);
    let old = now.saturating_sub(KEEP_MS);
    assert!(old <= stale);
    db.execute(
        "UPDATE replay SET draft = NULL, why = 'never_landed', done_ms = ?1
         WHERE done_ms IS NULL AND at_ms < ?2",
        (now, stale),
    )?;
    db.execute("DELETE FROM replay WHERE at_ms < ?1", [old])?;
    Ok(())
}

fn next_row(db: &Connection, skip: &[Key]) -> Result<Option<CandidateRow>> {
    assert!(db.is_autocommit());
    assert!(skip.len() <= SKIP_MAX);
    let sql = "SELECT
            r.run, r.at_ms, r.nr, r.target, r.test, r.draft,
            h.id,
            h.record -> '$.run.base',
            h.record -> '$.runtime',
            h.proof -> '$.candidate.edit'
        FROM replay r
        JOIN run l ON l.record ->> '$.run.bug' = +r.bug
        JOIN run h ON h.id = coalesce(l.record ->> '$.landed_under', l.id)
        WHERE r.done_ms IS NULL
          AND r.test IS NOT NULL
          AND r.draft IS NOT NULL
          AND l.record ->> '$.outcome' = 'landed'
          AND l.record ->> '$.finished_ms' > r.at_ms
          AND l.record ->> '$.feedback' IS NOT 'false-positive'
          AND h.record ->> '$.feedback' IS NOT 'false-positive'
        ORDER BY l.record ->> '$.finished_ms' DESC, r.at_ms DESC, r.run DESC, r.nr ASC
        LIMIT ?1";
    let limit = if skip.is_empty() { 1 } else { SCAN_ROWS_MAX };
    let mut query = db.prepare(sql)?;
    let mut rows = query.query([limit as i64])?;
    while let Some(row) = rows.next()? {
        let one = CandidateRow {
            run: row.get(0)?,
            at_ms: row.get(1)?,
            nr: row.get(2)?,
            target: row.get(3)?,
            test: row.get(4)?,
            draft: row.get(5)?,
            landed_run: row.get(6)?,
            base: row.get(7)?,
            runtime: row.get(8)?,
            landed: row.get(9)?,
        };
        if !skip.contains(&(one.run, one.at_ms, one.nr)) {
            assert!(one.run > 0 && one.landed_run > 0);
            return Ok(Some(one));
        }
    }
    Ok(None)
}

fn parse_parts(row: &CandidateRow) -> Option<(Base, Runtime, Edit, Edit)> {
    assert!(row.run > 0);
    assert!(row.landed_run > 0);
    let base: Base = serde_json::from_str(row.base.as_deref()?).ok()?;
    let runtime: Runtime = serde_json::from_str(row.runtime.as_deref()?).ok()?;
    let landed: Edit = serde_json::from_str(row.landed.as_deref()?).ok()?;
    let draft: Edit = serde_json::from_str(&row.draft).ok()?;
    Some((base, runtime, landed, draft))
}

impl Repo {
    pub fn replay_due(&self, skip: &[Key]) -> Result<Option<Due>> {
        assert!(self.state_dir.is_absolute());
        assert!(skip.len() <= SKIP_MAX);
        let Some(db) = self.store().saved()? else {
            return Ok(None);
        };
        for _ in 0..DUE_TRY_MAX {
            let Some(row) = next_row(&db, skip)? else {
                return Ok(None);
            };
            let key = (row.run, row.at_ms, row.nr);
            let Some((base, runtime, landed, draft)) = parse_parts(&row) else {
                self.settle_replay(key, row.landed_run, &open_seen("gone"))?;
                continue;
            };
            let built = (|| -> Result<(Plan, Snapshot)> {
                let found = self.discover_base(base.clone(), Some(runtime))?;
                let plan = self.plan_for_target(found, runtime, &row.target, None, None)?;
                let snapshot = self.snapshot(&plan)?;
                Ok((plan, snapshot))
            })();
            let (plan, snapshot) = match built {
                Ok(built) => built,
                Err(error) if is_transient(&error) => return Err(error),
                Err(_) => {
                    self.settle_replay(key, row.landed_run, &open_seen("plan"))?;
                    continue;
                }
            };
            assert_eq!(plan.base, base);
            assert_eq!(plan.target, row.target);
            return Ok(Some(Due {
                run: row.run,
                at_ms: row.at_ms,
                nr: row.nr,
                target: row.target,
                test: row.test,
                draft,
                landed_run: row.landed_run,
                landed,
                plan,
                snapshot,
            }));
        }
        Ok(None)
    }

    pub fn replayed(&self, due: &Due, seen: &Seen) -> Result<()> {
        assert!(due.run > 0 && due.at_ms > 0);
        assert!(due.landed_run > 0);
        self.settle_replay(due.key(), due.landed_run, seen)
    }

    pub fn replay_open(&self, key: Key, landed_run: u64, why: &'static str) -> Result<()> {
        assert!(key.0 > 0 && key.1 > 0);
        assert!(landed_run > 0);
        self.settle_replay(key, landed_run, &open_seen(why))
    }

    fn settle_replay(
        &self,
        (run, at_ms, nr): (u64, u64, usize),
        landed_run: u64,
        seen: &Seen,
    ) -> Result<()> {
        assert!(run > 0 && at_ms > 0 && landed_run > 0);
        assert!(seen.refused.is_some());
        assert!(seen.landed.is_none() || seen.refused == Some(Truth::Fail));
        assert!(
            seen.base.is_none()
                || (seen.refused == Some(Truth::Fail) && seen.landed == Some(Truth::Pass))
        );
        let done_ms = now_ms()?;
        self.change(|db| {
            let changed = db.execute(
                "UPDATE replay
                 SET draft = NULL, landed_run = ?1, refused = ?2, landed = ?3,
                     base = ?4, why = ?5, done_ms = ?6
                 WHERE run = ?7 AND at_ms = ?8 AND nr = ?9",
                (
                    landed_run,
                    seen.refused.map(Truth::as_str),
                    seen.landed.map(Truth::as_str),
                    seen.base.map(Truth::as_str),
                    seen.why,
                    done_ms,
                    run,
                    at_ms,
                    nr,
                ),
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })
    }
}

pub(crate) fn is_transient(error: &anyhow::Error) -> bool {
    let is_db = error.chain().any(|cause| cause.is::<rusqlite::Error>());
    let io = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>());
    let is_io = io.is_some_and(|err| err.kind() != std::io::ErrorKind::AlreadyExists);
    assert!(error.chain().next().is_some());
    assert!(!is_io || io.is_some());
    is_db || is_io
}

fn open_seen(why: &'static str) -> Seen {
    assert!(!why.is_empty());
    assert!(why.is_ascii());
    Seen {
        refused: Some(Truth::Open),
        landed: None,
        base: None,
        why: Some(why),
    }
}
