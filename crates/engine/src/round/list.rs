use super::case::patch;
use super::*;
use crate::Shown;
use database::rows;
use std::collections::BTreeMap;
use symbiote_core::pile::{Collected, LISTED_MAX, Left, Listed, Pile, PileKey, Why};
use symbiote_core::schedule::kept_for_finding;
use symbiote_core::{Candidate, Stage};

const WAITING: &str = "SELECT id, run, body FROM line
    WHERE COLLECTED AND NOT (BEHIND) AND after_ms <= ?1";
const ACTIVE: &str = "WITH HELD, active AS (
    SELECT lead, own FROM carried WHERE NOT is_free
    UNION SELECT lead, lead FROM open JOIN run ON run.id = lead
        WHERE NOT is_free AND record ->> '$.left.why' <> 'urgent'
    UNION SELECT lead, lead FROM carried WHERE NOT is_free)";
const SHOW: &str = "own AS (
    WAITING
    UNION SELECT NULL, own, '{}' FROM active)";
const BUGS: &str = "SELECT json_object('run', own.run, 'bug', bug.id,
        'supplied', (SELECT max(id) FROM line AS given WHERE given.kind = 'fix'
            AND given.parent = bug.id AND given.run IS NULL AND given.state = 'waiting'),
        'scope', concat_ws(' ', run.record ->> '$.runtime', run.record ->> '$.run.base.branch'),
        'target', run.record ->> '$.run.target', 'harm', coalesce(bug.harm, 'medium'),
        'rule', (SELECT rule.id FROM line AS rule
            WHERE rule.id = files.parent AND rule.kind = 'invariant'
                AND rule.added_by <> 'symbiote'),
        'rest_until_ms', bug.body ->> '$.rest_until_ms',
        'since_ms', coalesce((SELECT added_ms FROM line WHERE run = own.run
            AND kind = 'proof' ORDER BY id DESC LIMIT 1), bug.added_ms),
        'is_asked', json(iif(EXISTS (SELECT 1 FROM line AS near WHERE near.added_by = 'agent'
            AND near.kind IN ('bug', 'files') AND near.id IN (bug.id, files.id, files.parent)),
            'true', 'false')),
        'is_urgent', json(iif(bug.harm IS 'critical' OR
            coalesce(bug.body ->> '$.update', bug.body ->> '$.undo') IS NOT NULL,
            'true', 'false')))
    FROM own JOIN run ON run.id = own.run JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
    LEFT JOIN line AS files ON files.id = bug.parent AND files.kind = 'files'";
pub(crate) const STALE: &str = "The earlier patch has not been confirmed on this revision.";
pub(crate) const CHUNK: &str = "SELECT proof -> '$.candidate' FROM run
    WHERE id = ?1 AND json_array_length(proof, '$.candidate.proof.rest') > 0";

#[derive(Clone, Debug, Serialize)]
pub struct Piles {
    pub piles: Vec<Pile>,
    pub chunks: BTreeMap<u64, Vec<u64>>,
    pub stages: BTreeMap<Action, Stage>,
    pub kept_for_finding: usize,
}

pub(super) fn ready(merged: &line::Merged) -> String {
    let asked = line::climbing(
        "SELECT id FROM own",
        "SELECT id FROM up WHERE parent IS NULL AND asked IN (1, 2)",
    );
    let sql = format!("WITH HELD, own AS ({WAITING}) {BUGS} WHERE NOT ?2 OR own.id IN ({asked})");
    merged.holding(&sql)
}

#[derive(Default)]
pub(crate) struct Collection {
    pub(crate) by_run: BTreeMap<u64, (u64, u64)>,
    pub(crate) rows: Vec<Collected>,
}

impl database::Reader {
    pub(crate) fn collecting(
        &self,
        now: u64,
        only_requested: bool,
        excluded: &BTreeSet<u64>,
    ) -> Result<Collection> {
        let sql = ready(&self.merged);
        let mut all = self.read::<Collected>(&sql, (now, false))?;
        all.retain(|bug| !excluded.contains(&bug.run));
        let requested = if only_requested {
            let asked = self.read::<Collected>(&sql, (now, true))?;
            BTreeSet::from_iter(asked.into_iter().map(|bug| bug.run))
        } else {
            BTreeSet::new()
        };
        let count = all.len();
        let mut by_run = BTreeMap::new();
        let mut rows = Vec::with_capacity(count);
        for pile in Pile::all(all, now) {
            let lead = &pile.bugs[0];
            let mixed = only_requested && pile.bugs.iter().any(|b| !requested.contains(&b.run));
            let alone = pile.why == Why::Early && pile.bugs.len() == 1;
            let due = if mixed || alone && lead.supplied.is_none() {
                u64::MAX
            } else if pile.why == Why::Early && !alone {
                pile.leaves_ms
            } else {
                0
            };
            assert!(lead.run > 0);
            by_run.extend(pile.bugs.iter().map(|bug| (bug.run, (lead.run, due))));
            rows.extend(pile.bugs);
        }
        assert_eq!(by_run.len(), count);
        assert_eq!(rows.len(), count);
        Ok(Collection { by_run, rows })
    }
}

impl Repo {
    pub fn piles(&self) -> Result<Piles> {
        let now = now_ms()?;
        let db = self.moment("HEAD")?;
        let merged = &db.merged;
        let show = format!("{ACTIVE}, {SHOW} {BUGS}").replace("WAITING", WAITING);
        let ready = db.read::<Collected>(&merged.holding(&show), [now])?;
        let sql = format!("{ACTIVE} SELECT json_array(lead, own) FROM active ORDER BY lead <> own");
        let mut chunks = BTreeMap::new();
        for (lead, run) in db.read::<(u64, u64)>(&merged.holding(&sql), [])? {
            chunks.entry(lead).or_insert_with(Vec::new).push(run);
        }
        assert!(chunks.iter().all(|(lead, runs)| runs[0] == *lead));
        assert!(ready.iter().all(|row| row.bug > 0));
        let mut piles = Pile::all(ready, now);
        for pile in &mut piles {
            pile.bugs.sort_by_key(|bug| {
                let lead = chunks.iter().find(|(_, runs)| runs.contains(&bug.run));
                lead.map_or((u64::MAX, false), |(&id, _)| (id, id != bug.run))
            });
        }
        let stages = Action::ALL.map(|action| (action, action.stage()));
        assert!(chunks.values().all(|runs| runs.len() <= LISTED_MAX));
        assert!(stages.is_sorted_by_key(|(action, _)| action));
        Ok(Piles {
            piles,
            chunks,
            stages: stages.into(),
            kept_for_finding: kept_for_finding(crate::places()?),
        })
    }
}

#[derive(Default)]
pub(super) struct Checked {
    merged: line::Merged,
    base: Option<Base>,
    ready: Vec<Collected>,
    members: BTreeMap<u64, (Base, Basis, Row)>,
    pub(super) changed: Vec<u64>,
    pub(super) paths: Option<acceptance::Companions>,
}

pub(super) struct Pruned {
    step: Step,
    eligible: usize,
}

pub(super) struct Cut {
    whole: Step,
    proves_again: bool,
    refused: Vec<usize>,
    told: Vec<(usize, String, String)>,
    unreal: Vec<(usize, Reply)>,
    reasons: Vec<Option<String>>,
    shown: BTreeMap<usize, Shown>,
    kept: Reply,
    is_gone: bool,
}

fn own_stages(run: &Trace) -> Result<&[journal::Stage]> {
    let last = run.stages.iter().rposition(|s| s.action == Action::Repair);
    let before = &run.stages[..last.context("a list without a draft")?];
    let returned = |s: &journal::Stage| {
        s.is_refusal()
            || s.meter.reason.as_deref() == Some("unfixed")
                && !matches!(&*s.result, "proposed" | "parted")
    };
    let start = before.iter().rposition(returned).map_or(0, |nr| nr + 1);
    let made = &run.stages[start..];
    let draft = made.iter().position(|s| s.action == Action::Repair);
    let made = &made[draft.expect("current draft")..];
    let end = made.iter().position(|s| s.action == Action::Publish);
    assert!(!made.is_empty());
    assert!(end != Some(0));
    Ok(&made[..end.unwrap_or(made.len())])
}

fn context_bytes(proof: &Proof, rule: &Basis) -> usize {
    assert!(proof.rest.is_empty());
    assert!(!proof.failure.is_empty());
    let content = json!([proof, rule.request.to_string()]).to_string();
    json!(content).to_string().len() + crate::PAGE_BYTES + crate::PLACES_BYTES_MAX
}

fn waiting(db: &rusqlite::Connection, run: u64) -> Result<Option<(Trace, Row, Next)>> {
    let trace = journal::trace(db, run)?.context("missing trace")?;
    let row = line::open(db, run)?.filter(|row| row.state == Progress::Waiting);
    let Some(row) = row.filter(|_| trace.outcome.is_none()) else {
        return Ok(None);
    };
    assert_eq!(row.run, Some(run));
    let Body::Proof(next) = &row.body else {
        return Ok(None);
    };
    let next: Next = serde_json::from_value(next.clone())?;
    assert!(next.step.rest().is_empty());
    Ok(Some((trace, row, next)))
}

pub(super) fn drafts(stages: &[journal::Stage]) -> usize {
    assert!(!stages.is_empty());
    let drafts = stages.iter().filter(|s| s.action == Action::Repair);
    let count = drafts.count();
    assert!(count > 0);
    count
}

fn put_back(db: &Saving<'_>, (run, row): (&Trace, u64), next: &Next, rejected: bool) -> Result<()> {
    assert!(run.outcome.is_none());
    assert!(next.step.rest().iter().all(|one| one.run != run.run.id));
    journal::save(db, run)?;
    line::hold(db, row, 0)?;
    let row = line::take(db, row, run.run.id, now_ms()?)?;
    let kind = next.step.kind().context("a list without a next step")?;
    hand(db, &run.run, (next, kind), Some(row))?;
    let is_repair = matches!(next.step, Step::Repair(_));
    if is_repair
        && (next.attempts.retries.repairs >= next.step.severity().rounds()
            || is_overspent(db, run.run.id, &next.step)?)
    {
        let end = [Outcome::NoRepair, Outcome::Rejected][usize::from(rejected)];
        return state::end(db, run.run.clone(), end).map(drop);
    }
    evidence(db, &run.run, &next.step)
}

impl Cut {
    pub(super) fn of(
        round: &Round,
        (step, reply): (&mut Step, &mut Reply),
        sheet: &mut Sheet,
    ) -> Option<Self> {
        let bugs = step.rest().len() + 1;
        assert!(bugs <= LISTED_MAX);
        let refused: BTreeSet<_> = match (&*step, &*reply) {
            _ if bugs == 1 => return None,
            (Step::Review(_), Reply::Review(false)) => (0..bugs).collect(),
            (Step::Review(_), Reply::Parted { refused, .. }) => refused.iter().copied().collect(),
            (Step::Repair(_), Reply::Repair(Some(_))) | (Step::Verify(_), Reply::Verify { .. }) => {
                sheet.refused.iter().map(|(nr, ..)| *nr).collect()
            }
            _ => return None,
        };
        let refused: Vec<_> = refused.into_iter().collect();
        let kept = match &*step {
            _ if refused.is_empty() => return None,
            Step::Verify(whole) | Step::Review(whole) => {
                let left = whole.part(&refused);
                let tests = left.map(|left| round.snapshot.kept_tests(&round.plan, &left.edit));
                Reply::Parted {
                    refused: refused.clone(),
                    fits: tests.is_some_and(|tests| tests.is_ok()),
                }
            }
            _ => (*reply).clone(),
        };
        let mut told = std::mem::take(&mut sheet.refused);
        if told.is_empty() {
            let summary = sheet
                .correction
                .as_ref()
                .map(|told| &told["review_summary"]);
            let all = summary.and_then(Value::as_array).into_iter().flatten();
            let all: Vec<_> = all.filter_map(Value::as_str).collect();
            let each = refused
                .iter()
                .flat_map(|nr| all.iter().map(|why| (*nr, String::new(), (*why).into())));
            told.extend(each);
        }
        let reasons = std::mem::take(&mut sheet.reasons);
        assert!(reasons.is_empty() || reasons.len() == bugs);
        let cut = Self {
            whole: step.clone(),
            is_gone: std::mem::take(&mut sheet.is_gone),
            proves_again: round.next.attempts.proves_again,
            told,
            unreal: std::mem::take(&mut sheet.unreal),
            reasons,
            shown: sheet.shown.clone(),
            refused,
            kept,
        };
        assert!(cut.told.iter().all(|(nr, ..)| *nr < bugs));
        cut.answer((step, reply), sheet);
        Some(cut)
    }

    fn answer(&self, (step, reply): (&mut Step, &mut Reply), sheet: &mut Sheet) {
        assert!(!self.refused.is_empty());
        assert_eq!(step.action(), self.whole.action());
        self.mark(0, &mut sheet.meter);
        if !self.refused.contains(&0) {
            (*step, *reply) = (self.left(), self.kept.clone());
            return;
        }
        match &self.whole {
            Step::Review(_) => {
                sheet.correction.get_or_insert_default()["review_summary"] = json!(self.why(0));
                *reply = self.unreal(0).cloned().unwrap_or(Reply::Review(false));
            }
            Step::Repair(_) => {
                sheet.correction = Some(json!({"patch_error": self.why(0)}));
                *reply = Reply::Repair(None);
            }
            Step::Verify(_) => {
                sheet.is_gone = self.is_gone;
                sheet.correction = Some(json!({"check_diagnostic": self.why(0)}));
            }
            _ => unreachable!(),
        }
        *step = self.alone(0);
        assert!(step.rest().is_empty());
        assert_ne!(reply.repair_failed(), self.unreal(0).is_some());
    }

    fn unreal(&self, nr: usize) -> Option<&Reply> {
        assert!(nr <= self.whole.rest().len());
        assert!(self.unreal.len() <= self.refused.len());
        let own = self.unreal.iter().find(|(at, _)| *at == nr);
        own.map(|(_, reply)| reply)
    }

    fn end(&self, nr: usize) -> Option<Outcome> {
        assert!(nr > 0);
        assert!(self.refused.contains(&nr));
        if self.is_gone {
            return Some(Outcome::Stale);
        }
        match self.alone(nr).advance(self.unreal(nr)?.clone()) {
            Ok(Step::Stop(end)) => Some(end),
            _ => None,
        }
    }

    fn left(&self) -> Step {
        assert!(!self.refused.is_empty());
        match &self.whole {
            Step::Repair(proof) => {
                let left = proof.without(&self.refused);
                Step::Repair(left.expect("a mended bug"))
            }
            whole => whole.clone(),
        }
    }

    fn alone(&self, nr: usize) -> Step {
        assert!(nr <= self.whole.rest().len());
        assert!(!self.whole.rest().is_empty());
        let others = (0..=self.whole.rest().len()).filter(|at| *at != nr);
        match &self.whole {
            Step::Verify(whole) => Step::Verify(whole.of(nr)),
            Step::Review(whole) => Step::Review(whole.of(nr)),
            Step::Repair(proof) => {
                let own = proof.without(&others.collect::<Vec<_>>());
                Step::Repair(own.expect("a bug of this list"))
            }
            step => unreachable!("a list at {:?}", step.action()),
        }
    }

    fn why(&self, nr: usize) -> Vec<&str> {
        assert!(self.refused.contains(&nr));
        let own = self
            .told
            .iter()
            .filter(|(at, _, why)| *at == nr && !why.is_empty());
        let mut seen = BTreeSet::new();
        let reasons = own.map(|(_, _, why)| why.as_str());
        let why: Vec<_> = reasons.filter(|why| seen.insert(*why)).collect();
        assert_eq!(why.len(), seen.len());
        assert!(why.len() <= self.told.len());
        why
    }

    fn mark(&self, nr: usize, meter: &mut Meter) {
        assert!(nr <= self.whole.rest().len());
        assert!(self.reasons.is_empty() || self.reasons.len() == self.whole.rest().len() + 1);
        if let Some(reason) = self.reasons.get(nr) {
            meter.reason.clone_from(reason);
        }
        if !self.refused.contains(&nr) {
            if let Step::Verify(fix) | Step::Review(fix) = &self.whole
                && !self.is_parted()
                && fix.edit.shares_piece(&self.refused)
            {
                meter.reason = Some("shared_piece".into());
            }
        } else if !self.told.is_empty() {
            let why = self.why(nr).join(" | ");
            let why = symbiote_core::clipped(&why, state::REASON_BYTES_MAX);
            meter.summary = Some(why.to_owned()).filter(|why| !why.is_empty());
            if !matches!(self.whole, Step::Review(_)) {
                meter.reason = Some("unfixed".into());
            }
        }
        assert!(meter.calls.iter().all(|call| call.calls.is_empty()));
    }

    fn label(&self, nr: usize) -> &'static str {
        assert!(nr <= self.whole.rest().len());
        assert!(!self.refused.is_empty());
        let is_refused = self.refused.contains(&nr);
        let fits = !self.is_parted();
        match (&self.whole, is_refused) {
            (Step::Repair(_), _) => ["proposed", "no_valid_edit"][usize::from(is_refused)],
            (Step::Verify(_), _) => ["parted", "checks_failed"][usize::from(is_refused)],
            (_, true) => match self.unreal(nr) {
                Some(Reply::InvalidProbe) => "invalid_probe",
                Some(Reply::WrongInvariant) => "wrong_invariant",
                Some(Reply::SourcesDisagree) => "sources_disagree",
                _ => "rejected",
            },
            (_, false) => ["parted", "approved"][usize::from(fits)],
        }
    }

    fn leads(&self, nr: usize) -> bool {
        assert!(nr > 0);
        let kept = (0..=self.whole.rest().len()).find(|at| !self.refused.contains(at));
        assert!(kept.is_some() || self.refused.contains(&nr));
        kept == Some(nr)
    }

    fn is_parted(&self) -> bool {
        assert!(!self.refused.is_empty());
        matches!(self.kept, Reply::Parted { fits: false, .. })
    }

    pub(super) fn correct(&self, is_parted: bool, attempts: &mut Attempts) {
        assert!(!is_parted || !self.refused.contains(&0));
        assert!(!self.refused.is_empty());
        if is_parted {
            self.part(attempts);
        } else if self.refused.contains(&0) {
            attempts.regroup();
        }
    }

    fn part(&self, attempts: &mut Attempts) {
        assert!(self.is_parted());
        assert!(self.refused.len() <= self.whole.rest().len());
        if let Step::Verify(whole) | Step::Review(whole) = &self.whole {
            attempts.part(whole, &without(whole, &self.refused));
        }
    }

    fn give_back(&self, nr: usize, next: &mut Next, saved: bool) {
        assert!(self.refused.contains(&nr));
        let attempts = &mut next.attempts;
        if saved {
            let proof = &self.whole.rest()[nr - 1].proof;
            attempts.takes_over(None, proof);
            next.step = Step::Repair(proof.clone());
        }
        let mut shown = self.shown.get(&nr).cloned().unwrap_or_default();
        let (own, key) = match &self.whole {
            Step::Review(whole) | Step::Verify(whole) => {
                let edit = whole.of(nr).edit;
                if !saved {
                    shown.patch = patch(&edit);
                }
                let key = match self.whole {
                    Step::Review(_) => "review_summary",
                    _ => "check_diagnostic",
                };
                (Some(edit), key)
            }
            _ => (None, "patch_error"),
        };
        attempts.returned(own.as_ref(), (key, &self.why(nr)), shown);
        attempts.regroup();
    }
}

impl Round {
    pub(super) fn is_outdated(&self, repo: &Repo) -> Result<bool> {
        let Step::Repair(proof) = &self.next.step else {
            return Ok(false);
        };
        let run = repo.trace(self.ticket.id)?.context("missing trace")?;
        assert_eq!(run.run.base, self.ticket.base);
        let base = repo.base()?;
        let is_bound = !proof.is_plain() || self.ticket.undo.is_some() || run.has_draft();
        if is_bound || base.branch != run.run.base.branch || base.head == run.run.base.head {
            return Ok(false);
        }
        let earlier = run.run.base.head.clone();
        let now = Trace {
            run: Ticket { base, ..run.run },
            ..run
        };
        let moved = repo.moved(&now, &earlier)?;
        assert!(proof.rest.is_empty());
        Ok(moved.contains(&self.ticket.target))
    }

    fn can_add(
        &self,
        repo: &Repo,
        models: &[&str],
        kin: &mut Vec<String>,
        trace: &Trace,
    ) -> Result<bool> {
        assert_ne!(trace.run.id, self.ticket.id);
        if models.is_empty() {
            return Ok(true);
        }
        if kin.is_empty() {
            let lead = repo.trace(self.ticket.id)?.context("missing lead")?;
            kin.extend(repo.finders(&lead)?);
            kin.extend(repo.writers(&lead)?);
        }
        let before = kin.len();
        kin.extend(repo.finders(trace)?);
        kin.extend(repo.writers(trace)?);
        let fits = self.plan.standings.has_panel(Action::Review, models, kin);
        if !fits {
            kin.truncate(before);
        }
        assert!(kin.len() >= before);
        Ok(fits)
    }

    pub(super) fn prune(&mut self, repo: &Repo, models: &[&str]) -> Result<Option<Pruned>> {
        let step = &self.next.step;
        if !matches!(step, Step::Repair(_))
            && (step.rest().is_empty() || !matches!(step, Step::Verify(_) | Step::Review(_)))
        {
            return Ok(None);
        }
        if let Some(bug) = self.ticket.bug
            && self.plan.update.is_none()
            && repo.rule_for(&self.plan, bug, true)?.is_none()
        {
            self.next.step = Step::Stop(Outcome::Stale);
            return Ok(None);
        }
        let mut rest = step.rest();
        if matches!(step, Step::Review(_) | Step::Repair(_)) {
            let mut kin = vec![];
            for (at, one) in rest.iter().enumerate() {
                let trace = repo.trace(one.run)?.context("missing trace")?;
                if !self.can_add(repo, models, &mut kin, &trace)? {
                    rest = &rest[..at];
                    break;
                }
            }
        }
        let mut gone = repo.rules_of(&mut self.plan, rest)?;
        gone.extend(rest.len() + 1..=step.rest().len());
        if gone.is_empty() {
            return Ok(None);
        }
        assert!(gone[0] > 0);
        let next = match step {
            Step::Repair(proof) => Step::Repair(proof.without(&gone).expect("lead remains")),
            Step::Verify(whole) | Step::Review(whole) => {
                let left = whole.part(&gone);
                if let Some(left) =
                    left.filter(|left| self.snapshot.kept_tests(&self.plan, &left.edit).is_ok())
                {
                    Step::Verify(left)
                } else {
                    self.next.attempts.part(whole, &without(whole, &gone));
                    Step::Repair(whole.proof.without(&gone).expect("lead remains"))
                }
            }
            _ => unreachable!(),
        };
        assert_eq!(next.rest().len(), self.plan.others.len());
        let eligible = rest.len();
        let step = std::mem::replace(&mut self.next.step, next);
        Ok(Some(Pruned { step, eligible }))
    }

    pub(super) fn removed(&self, db: &Saving<'_>, host: &Trace, old: Pruned) -> Result<()> {
        let step = old.step.action().context("missing step")?;
        let rest = old.step.rest();
        let left = head::departure(db, host, rest, step)?;
        let kept = self.next.step.rest();
        assert_eq!(host.run.id, self.ticket.id);
        assert!(old.eligible <= rest.len());
        for (at, one) in rest.iter().enumerate() {
            if kept.iter().any(|other| other.run == one.run) {
                continue;
            }
            journal::update(db, one.run, |run| {
                Reading::copy(db, host, run)?;
                let reason = if at < old.eligible {
                    "rule_or_files_changed"
                } else {
                    "not_enough_reviewers"
                };
                run.departed.push(left(reason));
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn retained(
        &self,
        db: &Saving<'_>,
        options: &Options,
        excluded: &BTreeSet<u64>,
    ) -> Result<bool> {
        let rest = self.next.step.rest();
        assert!(!rest.is_empty());
        assert!(rest.len() < LISTED_MAX);
        let id = self.ticket.id;
        if line::open(db, id)? != self.row {
            return Ok(false);
        }
        let mut ids = vec![id];
        for one in rest {
            if excluded.contains(&one.run) {
                return Ok(false);
            }
            let Some((trace, row, next)) = waiting(db, one.run)? else {
                return Ok(false);
            };
            if row.after_ms > now_ms()?
                || trace.run.target != one.target
                || !matches!(next.step, Step::Repair(_))
            {
                return Ok(false);
            }
            ids.push(one.run);
        }
        if !options.only_requested {
            return Ok(true);
        }
        let sql = line::climbing(
            "SELECT id FROM line WHERE kind = 'proof' AND run IN (SELECT value FROM json_each(?1))
                AND state = 'waiting'",
            "SELECT json_quote(count(*)) FROM up WHERE parent IS NULL AND asked IN (1, 2)",
        );
        let count = rows::<usize>(db, &sql, [json!(ids).to_string()])?;
        Ok(count == [ids.len()])
    }

    pub(super) fn needs_queue(&self, pruned: bool) -> bool {
        assert!(matches!(self.next.step, Step::Repair(_)));
        assert!(self.ticket.id > 0);
        pruned
            || self
                .row
                .as_ref()
                .is_none_or(|row| row.body.kind() != Kind::Proof)
    }

    pub(super) fn requeue(&mut self, repo: &Repo, pruned: Option<Pruned>) -> Result<()> {
        let id = self.ticket.id;
        assert!(matches!(self.next.step, Step::Repair(_)));
        assert!(id > 0);
        repo.change(|db| {
            self.claim(db)?;
            journal::update(db, id, |trace| {
                if let Some(old) = pruned {
                    self.removed(db, trace, old)?;
                }
                trace.run.base.clone_from(&self.ticket.base);
                Ok(())
            })?;
            self.evidence(db, &self.next.step)?;
            self.hand_on(db, Outcome::Stale, false)
        })
    }

    fn ready(
        &self,
        db: &rusqlite::Connection,
        merged: &line::Merged,
        only_requested: bool,
        excluded: &BTreeSet<u64>,
    ) -> Result<Option<Pile>> {
        let id = self.ticket.id;
        assert!(id > 0);
        let sql = ready(merged);
        let now = now_ms()?;
        let mut all = rows::<Collected>(db, &sql, (now, false))?;
        all.retain(|bug| !excluded.contains(&bug.run));
        let mut piles = Pile::all(all, now).into_iter();
        let Some(pile) = piles.find(|pile| pile.bugs[0].run == id) else {
            return Ok(None);
        };
        if only_requested {
            let asked = rows::<Collected>(db, &sql, (now, true))?;
            let asked = BTreeSet::from_iter(asked.into_iter().map(|bug| bug.run));
            if pile.bugs.iter().any(|bug| !asked.contains(&bug.run)) {
                return Ok(None);
            }
        }
        assert!(!pile.bugs.is_empty());
        Ok(Some(pile))
    }

    fn partner(
        &self,
        repo: &Repo,
        trace: &mut Trace,
        next: &Next,
        changed: &mut Vec<u64>,
    ) -> Result<Option<(Basis, usize)>> {
        let Step::Repair(proof) = &next.step else {
            return Ok(None);
        };
        assert!(proof.rest.is_empty());
        assert_ne!(trace.run.id, self.ticket.id);
        let run = &trace.run;
        if proof.update.is_some()
            || run.undo.is_some()
            || next.attempts.retries.repairs >= next.step.severity().rounds()
            || !trace.matches_rules(&self.plan.file_rules)
            || !repo
                .can_join(&self.plan, &run.target, run.id, &proof.claim)
                .unwrap_or(false)
        {
            return Ok(None);
        }
        let bug = run.bug.context("a proof without a bug")?;
        let Some(rule) = repo.rule_for(&self.plan, bug, false)? else {
            return Ok(None);
        };
        if run.base != self.ticket.base && !trace.has_draft() {
            let earlier = std::mem::replace(&mut trace.run.base, self.ticket.base.clone());
            let moved = repo.moved(trace, &earlier.head);
            trace.run.base = earlier;
            if !moved.is_ok_and(|paths| !paths.contains(&trace.run.target)) {
                changed.push(trace.run.id);
                return Ok(None);
            }
        }
        let bytes = context_bytes(proof, &rule) + next.attempts.case_bytes();
        Ok(Some((rule, bytes)))
    }

    pub(super) fn compared(
        &self,
        controller: &Controller<'_>,
        models: &[&str],
        excluded: &BTreeSet<u64>,
    ) -> Result<Checked> {
        let Step::Repair(proof) = &self.next.step else {
            return Ok(Checked::default());
        };
        if !proof.rest.is_empty() {
            return Ok(Checked::default());
        }
        let (repo, id) = (controller.repo, self.ticket.id);
        let db = repo.store().open()?;
        let merged = repo.merged_runs(&db, "HEAD")?;
        let Some(pile) = self.ready(&db, &merged, controller.options.only_requested, excluded)?
        else {
            return Ok(Checked::default());
        };
        let mut checked = Checked {
            merged,
            base: Some(journal::trace(&db, id)?.context("missing lead")?.run.base),
            ready: pile.bugs,
            ..Checked::default()
        };
        if checked.ready.len() == 1 || proof.update.is_some() || self.ticket.undo.is_some() {
            return Ok(checked);
        }
        let Some(rule) = repo.rule_for(&self.plan, checked.ready[0].bug, true)? else {
            return Ok(Checked::default());
        };
        let mut bytes = context_bytes(proof, &rule) + self.next.attempts.case_bytes();
        let files = crate::learning::FILES_PER_REPAIR / self.plan.files_max(1);
        let mut kin = vec![];
        for bug in &checked.ready[1..] {
            if checked.members.len() + 1 >= files.min(LISTED_MAX) {
                break;
            }
            let run = bug.run;
            let Some((mut trace, row, next)) = waiting(&db, run)? else {
                continue;
            };
            let partner = self.partner(repo, &mut trace, &next, &mut checked.changed)?;
            let Some((rule, size)) = partner else {
                continue;
            };
            if bytes + size > crate::CONTEXT_BYTES_MAX / 2 {
                continue;
            }
            let paths = repo.companions(&self.plan, id, [run].into_iter(), None)?;
            if !paths.paths.contains_key(&run) || !self.can_add(repo, models, &mut kin, &trace)? {
                continue;
            }
            bytes += size;
            checked
                .paths
                .get_or_insert_default()
                .paths
                .extend(paths.paths);
            checked.members.insert(run, (trace.run.base, rule, row));
        }
        assert!(checked.members.len() < LISTED_MAX);
        assert!(!checked.members.contains_key(&id));
        Ok(checked)
    }

    pub(super) fn gather(
        &mut self,
        db: &Saving<'_>,
        checked: &mut Checked,
        options: &Options,
        excluded: &BTreeSet<u64>,
    ) -> Result<Option<(Left, PileKey)>> {
        if checked.ready.is_empty() {
            return Ok(None);
        }
        let id = self.ticket.id;
        let Some(pile) = self.ready(db, &checked.merged, options.only_requested, excluded)? else {
            return Ok(None);
        };
        let trace = journal::trace(db, id)?.context("missing lead")?;
        if pile.bugs != checked.ready
            || line::open(db, id)? != self.row
            || Some(trace.run.base) != checked.base
        {
            return Ok(None);
        }
        if let Some(row) = pile.bugs[0].supplied {
            self.supplied = Some(line::row(db, row)?);
            return Ok(None);
        }
        let runs = pile.bugs.iter().map(|bug| bug.run);
        let runs = runs.filter(|run| *run == id || checked.members.contains_key(run));
        let runs = Vec::from_iter(runs);
        let left = Left::of(&pile.bugs, &runs, (options.pile_clock)()?);
        if left.why == Why::Early {
            return Ok(None);
        }
        let Step::Repair(lead) = &mut self.next.step else {
            unreachable!()
        };
        let mut rest = vec![];
        for &run in &runs[1..] {
            let (earlier, rule, expected) = &checked.members[&run];
            let Some((trace, row, next)) = waiting(db, run)? else {
                return Ok(None);
            };
            if earlier != &trace.run.base || expected != &row {
                checked.changed.push(run);
                return Ok(None);
            }
            let Step::Repair(proof) = next.step else {
                unreachable!()
            };
            let target = trace.run.target;
            rest.push(Listed { run, target, proof });
            self.plan.others.push(rule.clone());
            self.next.attempts.proves_again |=
                trace.run.base != self.ticket.base || next.attempts.proves_again;
        }
        assert_eq!(rest.len(), self.plan.others.len());
        assert_eq!(rest.len() + 1, runs.len());
        lead.rest = rest;
        Ok(Some((left, pile.key())))
    }

    pub(super) fn part(&self, db: &Saving<'_>, cut: &Cut) -> Result<()> {
        let mut host = journal::trace(db, self.ticket.id)?.context("missing trace")?;
        let changed = host.changed.clone();
        if cut.refused.contains(&0)
            && let Reply::Repair(Some(edit)) = &cut.kept
        {
            let patches = self.snapshot.patched(&self.plan, edit);
            host.changed = self
                .snapshot
                .changed(&patches.context("an edit that fits")?);
        }
        let (own, shares, count) = cut.distribute(db, &mut host, (false, false))?;
        host.changed = changed;
        host.shared(own, shares, count);
        journal::save(db, &host)
    }

    pub(super) fn spent(&self, db: &Saving<'_>, rest: &[Listed], rejected: bool) -> Result<()> {
        assert!((1..LISTED_MAX).contains(&rest.len()));
        let host = journal::trace(db, self.ticket.id)?.context("missing trace")?;
        let (stages, count) = (own_stages(&host)?, rest.len() + 1);
        let last = stages.last().context("missing draft")?;
        let left = head::departure(db, &host, rest, last.action)?;
        let mut shares = 0;
        for one in rest {
            let Some((mut run, row, mut next)) = waiting(db, one.run)? else {
                continue;
            };
            Reading::copy(db, &host, &run)?;
            run.departed.push(left(&last.result));
            run.share(stages, None, (1, count), |_| ());
            run.tested_on.clone_from(&host.tested_on);
            next.attempts.drafted(drafts(stages));
            next.attempts.proves_again |= run.run.base != host.run.base;
            run.run.base.clone_from(&host.run.base);
            put_back(db, (&run, row.id), &next, rejected)?;
            shares += 1;
        }
        assert!(shares < count);
        journal::update(db, self.ticket.id, |run| {
            run.departed.push(left(&last.result));
            run.shared(stages.len(), shares, count);
            Ok(())
        })
    }
}

impl Cut {
    fn distribute(
        &self,
        db: &Saving<'_>,
        host: &mut Trace,
        (is_late, separate): (bool, bool),
    ) -> Result<(usize, usize, usize)> {
        let action = self.whole.action().context("missing split step")?;
        let left = head::departure(db, host, self.whole.rest(), action)?;
        if self.refused.contains(&0) {
            host.departed.push(left(self.label(0)));
        }
        let late = host.prior_attempts.last().filter(|_| is_late);
        let stages = own_stages(host)?;
        let count = self.whole.rest().len() + 1;
        let mut shares = 0;
        for (one, nr) in self.whole.rest().iter().zip(1..) {
            let is_refused = self.refused.contains(&nr);
            let due = is_refused && !separate || self.leads(nr);
            let Some((mut run, row, mut next)) = waiting(db, one.run)?.filter(|_| due) else {
                continue;
            };
            Reading::copy(db, host, &run)?;
            if is_refused {
                run.departed.push(left(self.label(nr)));
            } else {
                run.pile.clone_from(&host.pile);
            }
            run.tested_on.clone_from(&host.tested_on);
            let own = [count - self.refused.len(), 1][usize::from(is_refused)];
            let saved = host.run.proposal.is_some();
            let mark = |meter: &mut Meter| self.mark(nr, meter);
            let marked = if saved {
                run.share(stages, None, (own, count), mark);
                late.map_or(&[][..], std::slice::from_ref)
            } else {
                stages
            };
            let label = match (saved, is_refused) {
                (true, false) => "parted",
                _ => self.label(nr),
            };
            run.share(marked, Some(label), (own, count), mark);
            shares += own;
            next.attempts.proves_again |= saved || run.run.base != host.run.base;
            run.run.base.clone_from(&host.run.base);
            if let Some(end) = is_refused.then(|| self.end(nr)).flatten() {
                journal::save(db, &run)?;
                state::end(db, run.run, end)?;
                continue;
            }
            let failed = drafts(stages) - usize::from(!is_refused);
            next.attempts.drafted(failed);
            if !is_refused {
                next.attempts.proves_again |= self.proves_again;
                self.lead(&mut run, host, &mut next, one)?;
            } else {
                self.give_back(nr, &mut next, saved);
            }
            let end = host.delivery.as_ref().map(|r| r.outcome);
            let review = matches!(self.whole, Step::Review(_));
            let rejected = is_refused && end.map_or(review, |e| e == Outcome::Rejected);
            put_back(db, (&run, row.id), &next, rejected)?;
        }
        assert!(shares < count);
        let last = stages.len() + usize::from(host.run.proposal.is_some());
        assert!(last <= host.stages.len());
        Ok((last, shares, count))
    }

    fn lead(&self, run: &mut Trace, host: &Trace, next: &mut Next, one: &Listed) -> Result<()> {
        assert_eq!(run.run.id, one.run);
        assert_ne!(run.run.id, host.run.id);
        assert!(self.refused.contains(&0));
        run.changed.clone_from(&host.changed);
        let step = self.left().advance(self.kept.clone());
        next.step = step.map_err(|_| anyhow::anyhow!("a list without a next step"))?;
        let draft = own_stages(host)?
            .iter()
            .rfind(|s| s.action == Action::Repair);
        let author = draft
            .context("a list without a draft")?
            .meter
            .model
            .as_ref();
        next.attempts.takes_over(author, &one.proof);
        if self.is_parted() {
            self.part(&mut next.attempts);
        }
        Ok(())
    }
}

fn without(whole: &Candidate, refused: &[usize]) -> String {
    let count = whole.proof.rest.len() + 1;
    assert!(!refused.is_empty() && refused.len() < count);
    assert!(refused.iter().all(|nr| *nr < count));
    let kept = (0..count).filter(|nr| !refused.contains(nr));
    let pairs = kept.enumerate().map(|(now, old)| format!("{now} -> {old}"));
    let map = Vec::from_iter(pairs).join(", ");
    format!(
        "Prior bugs {refused:?} are out. Remove only their exclusive changes and tests. Keep \
        everything the remaining bugs need. Current bug -> prior.replace_patch.parts index: {map}."
    )
}

pub(crate) fn refresh(fix: &mut Candidate, changed: &[(usize, String)]) -> Result<()> {
    let rest = &mut fix.proof.rest;
    for (at, failure) in changed {
        let one = rest.get_mut(*at).context("missing listed proof")?;
        assert!(!failure.is_empty());
        one.proof.failure.clone_from(failure);
    }
    Ok(())
}

pub(crate) fn refused_since(host: &Trace, after: u64) -> bool {
    host.prior_attempts
        .last()
        .is_some_and(|s| s.started_ms > after && s.is_refusal())
}

pub(crate) fn split(
    db: &Saving<'_>,
    host: &mut Trace,
    whole: &Candidate,
    told: &[(usize, String)],
    after: Option<u64>,
) -> Result<()> {
    let parts: BTreeSet<_> = told.iter().map(|(nr, _)| *nr).collect();
    let separate = after.is_none();
    let refused = if separate {
        (0..=whole.proof.rest.len())
            .filter(|nr| !parts.contains(nr))
            .collect()
    } else {
        Vec::from_iter(parts)
    };
    assert!(!refused.is_empty());
    assert!(refused.iter().all(|nr| *nr <= whole.proof.rest.len()));
    let cut = Cut {
        proves_again: true,
        is_gone: false,
        whole: Step::Review(whole.clone()),
        told: told
            .iter()
            .map(|(nr, why)| (*nr, String::new(), why.clone()))
            .collect(),
        unreal: vec![],
        reasons: vec![],
        shown: BTreeMap::new(),
        kept: Reply::Parted {
            fits: whole.part(&refused).is_some(),
            refused: refused.clone(),
        },
        refused,
    };
    if let Some(why) = host.refusal() {
        let own = [(host.run.id, 0, why.clone())];
        Case::keep(db, &cut.whole, &own, &mut BTreeMap::new())?;
    }
    let late = after.is_some_and(|at| refused_since(host, at));
    let (last, shares, count) = cut.distribute(db, host, (late, separate))?;
    ensure!(!separate || shares > 0, "missing split repair");
    if late {
        host.prior_attempts
            .last_mut()
            .expect("a recheck")
            .retain_share(shares, count);
    }
    host.shared(last, shares, count);
    Ok(())
}

pub(crate) fn finish(db: &Saving<'_>, id: u64, outcome: Outcome) -> Result<()> {
    assert!(id > 0);
    assert!(matches!(outcome, Outcome::Landed | Outcome::Interrupted));
    let Some(whole) = rows::<Candidate>(db, CHUNK, [id])?.pop() else {
        return Ok(());
    };
    let host = journal::trace(db, id)?.context("missing trace")?;
    let stages = own_stages(&host)?;
    let rest = &whole.proof.rest;
    assert!((1..LISTED_MAX).contains(&rest.len()));
    let mut shares = 0;
    for (one, nr) in rest.iter().zip(1..) {
        let Some((mut run, ..)) = waiting(db, one.run)? else {
            continue;
        };
        run.share(stages, None, (1, rest.len() + 1), |_| ());
        run.run.base.clone_from(&host.run.base);
        if outcome == Outcome::Landed {
            run.landed_under = Some(id);
            run.run.proposal.clone_from(&host.run.proposal);
        } else {
            Reading::copy(db, &host, &run)?;
        }
        run.tested_on.clone_from(&host.tested_on);
        run.changed.clone_from(&host.changed);
        run.delivery.clone_from(&host.delivery);
        journal::save(db, &run)?;
        let proof = json!({"run": run.run, "candidate": whole.of(nr)});
        journal::prove(db, one.run, &proof)?;
        state::end(db, run.run, outcome)?;
        shares += 1;
    }
    journal::update(db, id, |run| {
        let end = run.stages.iter().rposition(|s| s.action == Action::Publish);
        let after = run.stages.len() - end.unwrap_or(run.stages.len());
        run.shared(stages.len() + after, shares, rest.len() + 1);
        Ok(())
    })
}
