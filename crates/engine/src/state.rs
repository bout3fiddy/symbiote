use crate::acceptance::approval;
use crate::database::{Saving, rows};
use crate::git::{Base, Repo};
use crate::journal;
use crate::line::{self, Progress};
use crate::round::{list, next};
use crate::{Plan, Sheet, Trace, talk};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use symbiote_core::{Outcome, schedule::CutOff};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub(crate) const REASON_BYTES_MAX: usize = 2400;
const REST_MS: u64 = 60_000;
const RED_MS: u64 = 15 * 60 * 1000;
const PRUNE_SEEN: &str = "DELETE FROM baseline_seen WHERE key NOT IN (SELECT key FROM baseline)";
const PAUSED: &str = "paused";
const CONTROLLER: &str = "controller.lock";
const HEAD: &str = "head.lock";
const LEAVING: &str = "leaving-";
const SENDING: &str = "sending-";
const LEASE_POLL: Duration = Duration::from_millis(50);
pub const LEASE_WAIT: Duration = Duration::from_secs(300);
const AT_WORK: &str = "SELECT json_quote(id) FROM working
    UNION SELECT json_quote(run) FROM attempt WHERE record ->> '$.duration_ms' IS NULL";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Undo {
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub title: String,
    pub branch: String,
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Search {
    Map,
    #[serde(untagged)]
    Files {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
        rule: u64,
        harm: Option<symbiote_core::Severity>,
        files: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub id: u64,
    pub base: Base,
    pub target: String,
    pub proposal: Option<Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Undo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bug: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<Search>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finder: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub outcome: Outcome,
}

pub fn atomic(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    ensure!(
        Path::new(name).file_name().is_some_and(|s| s == name),
        "invalid state filename"
    );
    let destination = dir.join(name);
    assert_eq!(destination.parent(), Some(dir));
    folder(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(destination)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) fn folder(dir: &Path) -> Result<()> {
    assert!(dir.is_absolute());
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_link = dir.symlink_metadata()?.is_symlink();
        ensure!(!is_link, "invalid state directory");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub struct Lease(File);

#[derive(Default)]
struct Handoffs {
    active: BTreeSet<u64>,
    sending: Option<u64>,
    stopped: BTreeMap<u64, String>,
}

impl Lease {
    pub fn shared(file: File) -> Result<Self> {
        ensure!(file.metadata()?.is_file(), "invalid lock file");
        file.lock_shared()?;
        Ok(Self(file))
    }

    pub fn of(file: File) -> Result<Option<Self>> {
        ensure!(file.metadata()?.is_file(), "invalid lock file");
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub fn end(&self) -> Result<()> {
        assert!(self.0.metadata()?.is_file());
        Ok(self.0.unlock()?)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Repo {
    pub fn running(&self) -> Result<bool> {
        assert!(self.state_dir.is_absolute());
        assert!(!CONTROLLER.starts_with(LEAVING));
        let path = self.state_dir.join(CONTROLLER);
        match File::options().write(true).open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            file => Ok(Lease::of(file?)?.is_none()),
        }
    }

    pub fn lease(&self, wait: Duration) -> Result<Lease> {
        let lease = self.wait_for(CONTROLLER, wait)?;
        assert!(lease.is_none() || self.running()?);
        lease.context("a controller is running")
    }

    pub(crate) fn hold_head(&self) -> Result<Lease> {
        assert!(self.root.is_absolute());
        let lease = self.wait_for(HEAD, LEASE_WAIT)?;
        lease.context("somebody else holds the checkout")
    }

    fn wait_for(&self, name: &str, wait: Duration) -> Result<Option<Lease>> {
        assert!(!name.is_empty());
        assert!(wait <= LEASE_WAIT);
        assert!(!LEASE_POLL.is_zero());
        let by = Instant::now() + wait;
        for _ in 0..=wait.as_millis() / LEASE_POLL.as_millis() + 1 {
            if let Some(file) = self.lock(name)? {
                return Ok(Some(file));
            }
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(LEASE_POLL.min(left));
        }
        Ok(None)
    }

    fn lock(&self, name: &str) -> Result<Option<Lease>> {
        assert!(self.state_dir.is_absolute());
        assert!(!name.contains('/'));
        folder(&self.state_dir)?;
        let mut file = File::options();
        let file = file.write(true).truncate(false).create(true);
        Lease::of(file.open(self.state_dir.join(name))?)
    }

    pub fn recover_workers(&self) -> Result<Vec<u64>> {
        let others = self.leaving()?;
        if others.is_empty() {
            self.forget_writing();
        }
        let jobs = self.recover(&|run| others.contains(run))?;
        assert!(self.working()?.iter().all(|job| others.contains(&job.id)));
        let left = self.approvals()?;
        let is_out = |fix: &line::Row| fix.run.is_some_and(|run| others.contains(&run));
        assert!(
            left.iter()
                .all(|fix| fix.state == Progress::Waiting || is_out(fix))
        );
        Ok(jobs)
    }

    pub fn recover(&self, is_out: &impl Fn(&u64) -> bool) -> Result<Vec<u64>> {
        let mut stopped = self.handoffs()?.stopped;
        stopped.retain(|run, _| !is_out(run));
        let jobs = self.change(|db| {
            let mut jobs: Vec<_> = self.working()?.iter().map(|job| job.id).collect();
            let mut fixes = self.approvals()?;
            jobs.retain(|run| !is_out(run));
            fixes.retain(|fix| !fix.run.as_ref().is_some_and(is_out));
            for id in &jobs {
                let by = if stopped.contains_key(id) {
                    CutOff::Stopped
                } else {
                    CutOff::Killed
                };
                leave(db, *id, by)?;
            }
            for fix in fixes {
                self.take_back(db, fix)?;
            }
            assert!(jobs.iter().all(|run| !is_out(run)));
            assert!(jobs.is_sorted_by(|one, next| one < next));
            Ok(jobs)
        })?;
        for name in stopped.values() {
            fs::remove_file(self.state_dir.join(name))?;
        }
        Ok(jobs)
    }

    pub fn leave(&self, run: u64, sending: Option<u64>) -> Result<Lease> {
        assert!(run > 0);
        assert_ne!(sending, Some(0));
        let prefix = if sending == Some(run) {
            SENDING
        } else {
            LEAVING
        };
        let word = self.lock(&format!("{prefix}{run}"))?;
        let word = word.context("left twice")?;
        assert!(word.0.metadata()?.is_file());
        Ok(word)
    }

    pub fn leaving(&self) -> Result<BTreeSet<u64>> {
        Ok(self.handoffs()?.active)
    }

    pub fn inherited(&self) -> Result<(BTreeSet<u64>, Option<u64>)> {
        let held = self.handoffs()?;
        assert!(held.sending.is_none_or(|run| held.active.contains(&run)));
        Ok((held.active, held.sending))
    }

    fn handoffs(&self) -> Result<Handoffs> {
        let mut held = Handoffs::default();
        folder(&self.state_dir)?;
        for entry in fs::read_dir(&self.state_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(run) = name
                .strip_prefix(LEAVING)
                .or_else(|| name.strip_prefix(SENDING))
            else {
                continue;
            };
            let run = run.parse()?;
            assert!(entry.path().starts_with(&self.state_dir));
            if self.lock(&name)?.is_none() {
                if name.starts_with(SENDING) {
                    ensure!(held.sending.replace(run).is_none(), "multiple deliveries");
                }
                assert!(held.active.insert(run));
            } else {
                assert!(held.stopped.insert(run, name).is_none());
            }
        }
        assert!(held.active.iter().all(|run| *run > 0));
        assert!(held.stopped.keys().all(|id| !held.active.contains(id)));
        Ok(held)
    }

    pub fn pause(&self, is_paused: bool) -> Result<Vec<u64>> {
        let mark = self.state_dir.join(PAUSED);
        if is_paused {
            atomic(&self.state_dir, PAUSED, b"")?;
        } else if mark.try_exists()? {
            fs::remove_file(mark)?;
        }
        ensure!(
            self.is_paused()? == is_paused,
            "another command ran as well"
        );
        let at_work = self.change(|db| rows::<u64>(db, AT_WORK, []))?;
        assert!(at_work.len() <= symbiote_core::schedule::TASKS_MAX);
        assert!(at_work.iter().all(|run| *run > 0));
        Ok(at_work)
    }

    pub fn is_paused(&self) -> Result<bool> {
        assert!(self.state_dir.is_absolute());
        Ok(self.state_dir.join(PAUSED).try_exists()?)
    }

    pub fn baseline(&self, plan: &Plan) -> Result<Option<Vec<[String; 2]>>> {
        let known = "SELECT failures FROM baseline WHERE key = ?1";
        let mut known = self.read::<Vec<[String; 2]>>(known, [plan.key()])?;
        assert!(known.len() <= 1);
        assert!(
            known
                .iter()
                .flatten()
                .flatten()
                .all(|part| !part.is_empty())
        );
        Ok(known.pop())
    }

    pub fn known_on(&self, plan: &Plan) -> Result<BTreeMap<String, Vec<[String; 2]>>> {
        let sql = "SELECT json_array(substr(key, length(?1) + 2), json(failures)) FROM baseline
            WHERE substr(key, 1, length(?1) + 1) = ?1 || ' '";
        assert!(!plan.base.head.is_empty());
        let known = self.read::<(String, Vec<[String; 2]>)>(sql, [plan.key()])?;
        assert!(known.iter().all(|(command, _)| !command.is_empty()));
        Ok(known.into_iter().collect())
    }

    fn expire(&self, now_ms: u64) -> Result<()> {
        assert!(now_ms > 0);
        let expired = "SELECT json_quote(key) FROM baseline
            WHERE instr(key, ' ') > 0 AND json_array_length(failures) > 0
                AND coalesce((SELECT at_ms FROM baseline_seen s WHERE s.key = baseline.key), 0)
                    <= ?1";
        let cutoff = now_ms.saturating_sub(RED_MS);
        if self.read::<String>(expired, [cutoff])?.is_empty() {
            return Ok(());
        }
        let until_ms = now_ms.saturating_add(REST_MS);
        assert!(until_ms > now_ms);
        let probe = "WITH waiting AS MATERIALIZED (
                SELECT line.id, bug.body ->> '$.update' IS NOT NULL AS updating
                FROM line JOIN run ON run.id = line.run
                LEFT JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
                WHERE line.kind = 'fix' AND line.state = 'waiting'
                    AND line.body ->> '$.attempts.held' = substr(?1, instr(?1, ':') + 1)
            ) UPDATE line SET after_ms = iif(
                id = (SELECT id FROM waiting ORDER BY updating, id LIMIT 1), ?2, ?3)
            WHERE id IN (SELECT id FROM waiting)";
        self.change(|db| {
            for key in rows::<String>(db, expired, [cutoff])? {
                assert!(key.contains(' '));
                db.execute(probe, (&key, now_ms, until_ms))?;
                assert_eq!(
                    db.execute("DELETE FROM baseline WHERE key = ?1", [&key])?,
                    1
                );
            }
            db.execute(PRUNE_SEEN, [])?;
            Ok(())
        })
    }

    pub(crate) fn rest(&self, now_ms: u64) -> Result<()> {
        assert!(now_ms > 0);
        self.expire(now_ms)?;
        let main = self.base().ok().map(|base| (base.head, base.branch));
        let (head, branch) = main.unwrap_or_default();
        let sql = "WITH held AS (
            SELECT line.id, line.run, line.after_ms,
                bug.body ->> '$.update' IS NOT NULL AS updating,
                run.record ->> '$.run.base.head' = ?1 AS same,
                run.record ->> '$.run.base.branch' <> ?2 OR EXISTS (
                    SELECT 1 FROM baseline WHERE json_array_length(failures) > 0
                        AND key = ?1 || ':' || (line.body ->> '$.attempts.held')) OR EXISTS (
                    SELECT 1 FROM line AS probe WHERE probe.kind = 'fix' AND probe.state = 'taken'
                        AND probe.body ->> '$.attempts.held' = line.body ->> '$.attempts.held'
                ) AS blocked
            FROM line JOIN run ON run.id = line.run
            LEFT JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
            WHERE line.kind = 'fix' AND line.state = 'waiting'
                AND line.body ->> '$.attempts.held' IS NOT NULL
                AND run.record ->> '$.outcome' IS NULL AND run.id NOT IN (SELECT id FROM working)
        ) SELECT json_array(id, iif(blocked OR same, NULL, run)) FROM held
            WHERE updating AND NOT same AND NOT blocked
                OR after_ms <= ?3 AND (blocked OR updating AND same)";
        let at = (&head, &branch, now_ms);
        type Held = (u64, Option<u64>);
        if self.read::<Held>(sql, at)?.is_empty() {
            return Ok(());
        }
        let until_ms = now_ms.saturating_add(REST_MS);
        assert!(until_ms > now_ms);
        self.change(|db| {
            for (row, run) in rows::<Held>(db, sql, at)? {
                let Some(run) = run else {
                    line::hold(db, row, until_ms)?;
                    continue;
                };
                let trace = journal::trace(db, run)?.context("missing update")?;
                let bug = trace.run.bug.context("update without a bug")?;
                assert!(!trace.is_pending());
                finish(db, trace.run, Outcome::Stale)?;
                let again = "UPDATE line SET state = 'waiting', outcome = NULL, after_ms = 0
                    WHERE id = ?1 AND run = ?2 AND outcome = 'stale'";
                ensure!(db.execute(again, (bug, run))? == 1, "the update changed");
            }
            Ok(())
        })
    }
}

pub(crate) fn release_held(db: &Saving<'_>, head: &str, held: &str) -> Result<()> {
    assert!(!head.is_empty());
    assert!(held.contains(' '));
    let sql = "UPDATE line SET body = json_set(body, '$.attempts.held', json('null')),
            after_ms = 0
        WHERE kind = 'fix' AND state = 'waiting' AND body ->> '$.attempts.held' = ?1
            AND NOT EXISTS (
                SELECT 1 FROM baseline
                WHERE key = ?2 || ':' || ?1 AND json_array_length(failures) > 0
            )
            AND NOT EXISTS (
                SELECT 1 FROM run JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
                WHERE run.id = line.run AND bug.body ->> '$.update' IS NOT NULL
            )";
    db.execute(sql, (held, head))?;
    Ok(())
}

pub(crate) fn measured(db: &Saving<'_>, plan: &Plan, sheet: &mut Sheet) -> Result<()> {
    if let Some(failures) = sheet.baseline_observed.take() {
        observed(db, &plan.key(), &failures)?;
    }
    for (command, failures) in &sheet.known {
        assert!(!command.is_empty());
        if sheet.fresh.contains(command) {
            observed(db, &format!("{} {command}", plan.key()), failures)?;
        }
    }
    assert!(sheet.baseline_observed.is_none());
    Ok(())
}

pub(crate) fn observed(db: &Saving<'_>, key: &str, failures: &[[String; 2]]) -> Result<()> {
    assert!(failures.iter().flatten().all(|part| !part.is_empty()));
    let sql = "INSERT OR REPLACE INTO baseline VALUES (?1, ?2)";
    let saved = db.execute(sql, (key, json!(failures).to_string()))?;
    assert_eq!(saved, 1);
    let stamp = "INSERT OR REPLACE INTO baseline_seen (key, at_ms) VALUES (?1, ?2)";
    assert_eq!(db.execute(stamp, (key, crate::now_ms()?))?, 1);
    db.execute(PRUNE_SEEN, [])?;
    Ok(())
}

pub(crate) fn leave(db: &Saving<'_>, id: u64, by: CutOff) -> Result<Record> {
    assert!(id > 0);
    let run = journal::trace(db, id)?.context("missing trace")?;
    let ticket = run.run;
    assert!(run.outcome.is_none());
    let goes_on = next::cut_off(db, id, by)?;
    if !goes_on || run.prior_attempts.len() >= journal::ATTEMPTS_MAX {
        return finish(db, ticket, Outcome::Interrupted);
    }
    journal::update(db, id, Trace::set_aside)?;
    let outcome = Outcome::Interrupted;
    Ok(Record { ticket, outcome })
}

pub(crate) fn finish(db: &Saving<'_>, ticket: Ticket, outcome: Outcome) -> Result<Record> {
    if outcome == Outcome::Landed || outcome == Outcome::Interrupted && ticket.proposal.is_some() {
        list::finish(db, ticket.id, outcome)?;
    }
    let record = end(db, ticket, outcome)?;
    assert_eq!(record.outcome, outcome);
    Ok(record)
}

pub(crate) fn end(db: &Saving<'_>, ticket: Ticket, outcome: Outcome) -> Result<Record> {
    assert!(ticket.id > 0);
    journal::update(db, ticket.id, |trace| trace.complete(outcome))?;
    if !matches!(outcome, Outcome::Interrupted | Outcome::Stale) {
        db.execute("DELETE FROM next WHERE run = ?1", [ticket.id])?;
    }
    talk::forget(db, ticket.id, "*")?;
    if ticket.row.is_some() && ticket.bug.is_none() {
        line::settle(db, &ticket, outcome)?;
    }
    let is_open = approval(db, ticket.id)?.is_some();
    assert!(!is_open || outcome == Outcome::Ready, "left a fix behind");
    Ok(Record { ticket, outcome })
}
