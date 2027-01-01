use super::*;
use database::{Reader, rows};
use line::{Body, Row};
use symbiote_core::line::{Kind, Rank};
use symbiote_core::pile::{LISTED_MAX, Listed, chunks};
pub use symbiote_core::schedule::Unfinished;
use symbiote_core::schedule::{Counts, CutOff, Demand, Load, POOLS, Queues};
use symbiote_core::{Severity, Stage};

const NEXT_BYTES_MAX: usize = journal::PROOF_BYTES_MAX;
const _: () = {
    assert!(NEXT_BYTES_MAX > journal::STAGES_MAX * PROBE_BYTES_MAX);
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Next {
    pub(crate) step: Step,
    pub(super) hunter: Option<String>,
    pub(super) attempts: Attempts,
}

impl Next {
    pub(super) fn check_fit(
        &mut self,
        repo: &Repo,
        run: &Trace,
        plan: &Plan,
        snapshot: &Snapshot,
    ) -> Result<Vec<Listed>> {
        assert!(run.outcome.is_none());
        assert_eq!(run.run.base, plan.base);
        if let Step::Verify(fix) | Step::Review(fix) | Step::Publish(fix) = &self.step
            && fix.proof.update.is_none()
            && let Err(why) = snapshot.kept_tests(plan, &fix.edit)
        {
            self.attempts.untested(fix, &why);
            self.step = self.step.clone().untested();
            let drafts = list::drafts(&run.stages);
            let retries = usize::from(self.attempts.retries.repairs);
            if drafts.saturating_sub(retries) >= usize::from(symbiote_core::REPAIRS_MAX)
                || is_overspent(&repo.store().open()?, run.run.id, &self.step)?
            {
                let rest = self.step.rest().to_vec();
                self.step = Step::Stop(Outcome::NoRepair);
                return Ok(rest);
            }
        }
        Ok(vec![])
    }

    pub(crate) fn first(plan: &Plan, step: Step) -> Self {
        assert!(!plan.target.is_empty());
        let is_code = plan.editable.contains_key(&plan.target);
        assert!(is_code || plan.basis.is_some() || plan.update.is_some());
        Self {
            step,
            hunter: plan.hunter_model.clone(),
            attempts: Attempts::default(),
        }
    }

    pub(crate) fn save(&self, db: &Saving<'_>, run: u64) -> Result<()> {
        assert!(run > 0);
        let record = database::record(self, NEXT_BYTES_MAX)?;
        let sql = "INSERT OR REPLACE INTO next (run, record) VALUES (?1, ?2)";
        let saved = db.execute(sql, (run, record))?;
        assert_eq!(saved, 1);
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Working {
    pub id: u64,
    pub action: Action,
    pub target: String,
    pub lens: Option<Lens>,
    pub model: Option<String>,
}

const LEFT: &str = "json_object('id', run, 'cut_offs', cut_offs, 'after_ms', after_ms)";
const UNFINISHED: &str = "WITH HELD SELECT
        json_object('id', id, 'cut_offs', max(cut_offs), 'after_ms', max(after_ms))
    FROM (
        SELECT id, cut_offs, after_ms FROM unfinished
        UNION ALL SELECT run, tries, after_ms FROM line
        WHERE state = 'waiting' AND kind IN ('proof', 'fix') AND run IS NOT NULL
            AND NOT (after_ms / 1000 < unixepoch() AND BEHIND)
    ) GROUP BY id ORDER BY id";

pub(crate) fn cut_off(db: &Saving<'_>, run: u64, by: CutOff) -> Result<bool> {
    assert!(run > 0);
    if let Some(mut row) = line::open(db, run)? {
        if row.state == line::Progress::Waiting {
            row = line::take(db, row.id, run, now_ms()?)?;
        }
        assert!(row.tries > 0);
        assert_eq!(row.run, Some(run));
        let left = Unfinished {
            id: run,
            cut_offs: row.tries - 1,
            after_ms: 0,
        };
        let left = left.retry(by);
        assert!(left.is_given_up() || left.cut_offs <= row.tries);
        row.tries = row.tries.min(left.cut_offs);
        line::put_back(db, &row, left.after_ms)?;
        return Ok(!left.is_given_up());
    }
    let sql = format!("SELECT {LEFT} FROM next WHERE run = ?1");
    let Some(left) = rows::<Unfinished>(db, &sql, [run])?.pop() else {
        return Ok(false);
    };
    assert_eq!(left.id, run);
    let left = left.retry(by);
    let sql = "UPDATE next SET cut_offs = ?2, after_ms = ?3 WHERE run = ?1";
    let saved = db.execute(sql, (run, left.cut_offs, left.after_ms))?;
    assert_eq!(saved, 1);
    Ok(!left.is_given_up())
}

pub(super) type Due = (u64, Rank, Option<Order>);

#[derive(Default)]
struct Repairs {
    ready: usize,
    has_full: bool,
    collecting: BTreeSet<u64>,
}

impl Look {
    pub(super) fn lead(
        &self,
        options: &Options,
        begun: Option<Due>,
        is_out: &impl Fn(&u64) -> bool,
    ) -> (bool, Option<Due>) {
        let Some((run, rank, _)) = begun else {
            return (false, None);
        };
        assert_ne!(rank, Rank::Urgent);
        assert!(!is_out(&run));
        let is_held = self.late[Slot::Front as usize];
        if !matches!(options.hunts, Hunts::Balance(_)) {
            return (options.hunts == Hunts::Lead && !is_held, begun);
        }
        let repairs = self.repairs(self.line.offered.iter(), is_out);
        let hunts_lead = !is_held && self.leads(options.hunts, &repairs, is_out);
        let due = [self.late_repairs(), BTreeSet::new()]
            .iter()
            .find_map(|late| {
                let is_kept =
                    |id: &u64| is_out(id) || repairs.collecting.contains(id) || late.contains(id);
                if is_kept(&run) {
                    self.due(options, None, &is_kept)
                } else {
                    begun
                }
            });
        assert!(due.is_none_or(|(run, ..)| !repairs.collecting.contains(&run)));
        assert!(due.is_none_or(|(_, rank, _)| rank != Rank::Urgent));
        (hunts_lead, due.or(begun))
    }

    fn repairs<'a>(
        &self,
        rows: impl Iterator<Item = &'a Waiting>,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Repairs {
        let offered = rows.filter(|row| row.collecting_since_ms.is_some());
        let offered = offered.filter_map(|row| Some((row.run?, row.demand(self.now_ms))));
        let own: BTreeMap<_, _> = offered.filter(|(run, _)| !is_out(run)).collect();
        let (rows, now_ms) = (self.line.piles.rows.iter(), self.now_ms);
        let rows = rows.filter(|row| own.contains_key(&row.run)).cloned();
        let mut groups = chunks(rows.collect(), now_ms);
        let grouped: BTreeSet<_> = groups.iter().flatten().copied().collect();
        assert_eq!(grouped.len(), groups.iter().map(Vec::len).sum::<usize>());
        let others = own.keys().filter(|run| !grouped.contains(run));
        groups.extend(others.map(|run| vec![*run]));
        let mut repairs = Repairs::default();
        let mut ready_runs = 0;
        for runs in groups {
            assert!(!runs.is_empty());
            assert!(runs.len() <= LISTED_MAX);
            let is_full = runs.len() == LISTED_MAX;
            if is_full || runs.iter().any(|run| own[run] != Demand::Collecting) {
                ready_runs += runs.len();
                repairs.ready += 1;
                repairs.has_full |= is_full;
            } else {
                repairs.collecting.extend(runs);
            }
        }
        assert_eq!(ready_runs + repairs.collecting.len(), own.len());
        assert!(repairs.ready <= ready_runs);
        assert!(!repairs.has_full || ready_runs >= LISTED_MAX);
        repairs
    }

    fn leads(&self, hunts: Hunts, repairs: &Repairs, is_out: &impl Fn(&u64) -> bool) -> bool {
        let offered = self.line.offered.iter().filter_map(|row| {
            let run = row.run.filter(|_| row.collecting_since_ms.is_none())?;
            (!is_out(&run)).then(|| row.demand(self.now_ms))
        });
        let ready = std::iter::repeat_n(Demand::Ready(Action::Repair), repairs.ready);
        let waiting = self
            .line
            .piles
            .by_run
            .values()
            .any(|&(lead, due)| due != 0 && due != u64::MAX && !is_out(&lead));
        let waits = !repairs.has_full && (waiting || !repairs.collecting.is_empty());
        let waits = waits.then_some(Demand::Collecting);
        let offered = offered.chain(ready).chain(waits);
        let paused = self.paused.iter().filter_map(|(run, action, ..)| {
            let step = (*action)?;
            (!is_out(run) && self.line.seats.has(step)).then_some(Demand::Ready(step))
        });
        let is_late = |step| Slot::of(step).is_some_and(|slot| self.late[slot as usize]);
        let demand = offered.chain(paused);
        assert!(!self.late[Slot::Front as usize]);
        assert!(!self.late[Slot::Judge as usize]);
        hunts.leads(demand.filter(|job| !matches!(job, Demand::Ready(step) if is_late(*step))))
    }

    fn late_repairs(&self) -> BTreeSet<u64> {
        let is_late = |step| step == Action::Repair && self.late[Slot::Repair as usize];
        let rows = self
            .line
            .offered
            .iter()
            .filter(|row| row.rank > Rank::Asked);
        let rows = rows
            .filter(|row| is_late(row.step))
            .filter_map(|row| row.run);
        let paused = self
            .paused
            .iter()
            .filter(|(_, step, rank, _)| *rank > Rank::Asked && step.is_some_and(is_late));
        let runs: BTreeSet<_> = rows.chain(paused.map(|(run, ..)| *run)).collect();
        assert!(runs.len() <= self.line.offered.len() + self.paused.len());
        assert!(runs.iter().all(|run| *run > 0));
        runs
    }

    pub(super) fn fresh(&self, begun: Option<Due>) -> Option<Rank> {
        let row = self
            .line
            .offered
            .iter()
            .find(|row| row.kind == Kind::Bug || row.is_report())?;
        assert!(row.is_report() || row.step == Action::Prove);
        let rank = row.rank.with_urgent(row.is_urgent());
        assert!(rank <= row.rank);
        let priority = row.order(self.ordinary_ms);
        let first = begun.is_none_or(|(_, other, old)| {
            if (rank == Rank::Urgent) != (other == Rank::Urgent) {
                return rank == Rank::Urgent;
            }
            old.is_some_and(|order| priority < order)
        });
        first.then_some(rank)
    }

    pub(super) fn due(
        &self,
        options: &Options,
        stage: Option<Stage>,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Option<Due> {
        let is_open = |step: Action, rank| options.may_ask(rank) || step.is_free();
        let is_turn = |step: Option<Action>, rank| {
            stage.is_none() || rank == Rank::Urgent || step.map(Action::stage) == stage
        };
        let begun = self.line.offered.iter();
        let begun = begun.filter(|row| matches!(row.kind, Kind::Proof | Kind::Fix));
        let mut due = Vec::from_iter(begun.filter_map(|row| {
            let rank = row.rank.min(Rank::Proven).with_urgent(row.is_urgent());
            let open = is_open(row.step, rank) && is_turn(Some(row.step), rank);
            let run = row.run?;
            let lead = self
                .line
                .piles
                .by_run
                .get(&run)
                .map_or(run, |&(lead, _)| lead);
            open.then_some((lead, rank, Some(row.order(self.ordinary_ms))))
        }));
        for (run, step, rank, order) in &self.paused {
            let has_seat = |step| *rank == Rank::Urgent || self.line.seats.has(step);
            let is_open = step.is_none_or(|step| is_open(step, *rank) && has_seat(step));
            if is_open && is_turn(*step, *rank) {
                due.push((*run, *rank, *order));
            }
        }
        assert!(due.len() <= self.line.offered.len() + self.paused.len());
        due.retain(|(run, ..)| !is_out(run));
        assert!(due.iter().all(|(run, ..)| *run > 0));
        due.into_iter()
            .min_by_key(|(_, rank, order)| (*rank != Rank::Urgent, order.is_none(), *order, *rank))
    }
}

const ACTIVE: &str = "SELECT json_array(id, action) FROM working
            UNION ALL SELECT json_array(run, record ->> '$.action') FROM attempt
            WHERE record ->> '$.duration_ms' IS NULL";

const LOAD: &str = "SELECT json_array(slot, pool, sum(busy_ms), count(*)) FROM spell
    WHERE ended_ms >= ?1 GROUP BY slot, pool";
const PROBES: &str = "SELECT json_array(run, body ->> '$.attempts.held') FROM line
    WHERE kind = 'fix' AND state = 'waiting' AND run IS NOT NULL
        AND body ->> '$.attempts.held' IS NOT NULL";

#[derive(Clone, Copy)]
pub struct Flow {
    pub at_ms: u64,
    pub counts: Counts,
    pub rechecks: usize,
    pub held: usize,
    pub late: [bool; SLOTS],
    pub costs: [u64; 2],
}

impl Look {
    fn active(db: &Reader, counts: &mut Counts) -> Result<(BTreeSet<u64>, usize)> {
        let open = db.approvals()?;
        let lane = acceptance::Occupancy::of(&open)?;
        counts[Slot::Merge as usize] = lane.counts();
        let approved: BTreeSet<u64> = open.iter().filter_map(|row| row.run).collect();
        let mut busy = lane.active_runs(&open);
        let mut rechecked = BTreeSet::new();
        let mut counted = BTreeSet::new();
        for (run, action) in db.read::<(u64, Action)>(ACTIVE, [])? {
            busy.insert(run);
            let is_again = approved.contains(&run);
            if is_again && action.is_check() {
                rechecked.insert(run);
            } else if let Some(slot) = Slot::of(action)
                && slot != Slot::Merge
                && counted.insert(run)
            {
                counts[slot as usize][1] += 1;
            }
        }
        assert!(rechecked.is_subset(&approved));
        assert!(counted.is_subset(&busy));
        Ok((busy, rechecked.len()))
    }

    pub(super) fn flow(&self, db: &Reader, servers: [usize; POOLS]) -> Result<Flow> {
        let mut counts = [[0; 2]; SLOTS];
        let (busy, rechecks) = Self::active(db, &mut counts)?;
        let probes = BTreeMap::from_iter(db.read::<(u64, String)>(PROBES, [])?);
        let (mut known, mut held) = (BTreeSet::new(), 0);
        let waiting = &self.line.waiting;
        let mut add = |step| {
            if let Some(slot) = Slot::of(step)
                && slot != Slot::Front
            {
                counts[slot as usize][0] += 1;
            }
        };
        for row in waiting {
            if row.is_behind || row.kind == Kind::Approval || row.collecting_since_ms.is_some() {
                continue;
            }
            if row.run.is_some_and(|run| busy.contains(&run)) {
                continue;
            }
            if row.step == Action::Verify
                && let Some(key) = row.run.and_then(|run| probes.get(&run))
                && !known.insert(key)
            {
                held += 1;
                continue;
            }
            add(row.step);
        }
        for (run, step, ..) in &self.paused {
            if let Some(step) = step
                && !busy.contains(run)
            {
                add(*step);
            }
        }
        let rows = waiting
            .iter()
            .filter(|row| !row.is_behind && row.kind != Kind::Approval);
        let repairs = self.repairs(rows, &|run| busy.contains(run));
        counts[Slot::Repair as usize][0] += repairs.ready;
        assert_eq!(counts[Slot::Front as usize][0], 0);
        assert!(self.now_ms > 0);
        let since = self.now_ms.saturating_sub(symbiote_core::pace::DAY_MS);
        let line = Queues {
            counts,
            rechecks,
            servers,
        };
        let load = Load::of(&db.read(LOAD, [since])?);
        let late = load.late(&line);
        let costs = load.costs();
        Ok(Flow {
            at_ms: self.now_ms,
            counts,
            rechecks,
            held,
            late,
            costs,
        })
    }
}

impl Repo {
    pub fn active_steps(&self) -> Result<Vec<(u64, Action)>> {
        let steps = self.read::<(u64, Action)>(ACTIVE, [])?;
        assert!(steps.iter().all(|(run, _)| *run > 0));
        assert!(steps.iter().all(|(_, action)| *action != Action::Plan));
        Ok(steps)
    }

    pub fn working(&self) -> Result<Vec<Working>> {
        let sql = "SELECT json_object('id', run.id, 'action', action,
                'target', run.record ->> '$.run.target', 'lens', run.record ->> '$.lens',
                'model', coalesce(next.record ->> '$.hunter', (
                    SELECT body ->> '$.hunter' FROM line WHERE run = run.id AND state = 'taken'
                        AND kind IN ('proof', 'fix') ORDER BY line.id DESC LIMIT 1)))
            FROM working JOIN run USING (id) LEFT JOIN next ON next.run = run.id ORDER BY run.id";
        let runs = self.read::<Working>(sql, [])?;
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        assert!(runs.iter().all(|run| !run.target.is_empty()));
        Ok(runs)
    }

    pub(crate) fn paused(
        db: &Reader,
        now_ms: u64,
        (only_requested, is_fast): (bool, bool),
    ) -> Result<Vec<Paused>> {
        let sql = line::climbing(
            "SELECT coalesce(record ->> '$.run.bug', record ->> '$.run.row') FROM run
                WHERE id IN (SELECT id FROM unfinished WHERE after_ms <= ?1)",
            "SELECT json_array(run.id, unfinished.record -> '$.step',
                    CASE WHEN asked = 2 THEN 'report'
                        WHEN asked = 1 THEN 'asked'
                        WHEN run.record ->> '$.run.bug' IS NOT NULL THEN 'proven'
                        ELSE 'own' END, iif(run.record ->> '$.run.bug' IS NULL, NULL, up.harm),
                    coalesce(up.bug_ms, run.record ->> '$.started_ms'), up.rest_until_ms,
                    iif(run.record ->> '$.run.bug' IS NULL, 0, coalesce(is_urgent, 0)))
                FROM unfinished JOIN run USING (id) LEFT JOIN up ON up.parent IS NULL
                    AND up.id = coalesce(run.record ->> '$.run.bug', run.record ->> '$.run.row')
                WHERE after_ms <= ?1 AND (NOT ?2 OR asked IN (1, 2)) ORDER BY run.id",
        );
        type Saved = (u64, Value, Rank, Option<Severity>, u64, Option<u64>, u8);
        let paused = db.read::<Saved>(&sql, (now_ms, only_requested))?;
        let ordinary_ms = (!is_fast).then_some(now_ms);
        assert!(paused.iter().all(|(run, ..)| *run > 0));
        let paused = paused
            .into_iter()
            .map(|(run, next, rank, harm, since, rest, urgent)| {
                let next = serde_json::from_value::<Step>(next).ok();
                let claimed = next.as_ref().and_then(Step::claim).and_then(|c| c.severity);
                let urgent = urgent > 0 || harm.is_none() && claimed == Some(Severity::Critical);
                let harm = harm.or(claimed);
                let step = next.and_then(|step| step.action());
                let order = step
                    .filter(|step| *step >= Action::Prove)
                    .map(|step| Order::new(step, harm, rest, since, ordinary_ms));
                (run, step, rank.with_urgent(urgent), order)
            });
        let paused = Vec::from_iter(paused);
        assert!(paused.iter().all(|(_, _, rank, _)| *rank <= Rank::Own));
        Ok(paused)
    }

    pub(super) fn begun(&self, run: u64) -> Result<(Value, Option<Row>)> {
        assert!(run > 0);
        let db = self.store().open()?;
        let Some(row) = line::open(&db, run)? else {
            let sql = "SELECT record FROM next WHERE run = ?1";
            let next = rows::<Value>(&db, sql, [run])?.pop();
            return Ok((next.context("missing step")?, None));
        };
        let (Body::Proof(next) | Body::Fix(next)) = &row.body else {
            anyhow::bail!("row {} holds no step", row.id)
        };
        let is_waiting = row.state == line::Progress::Waiting;
        ensure!(is_waiting, "row {} is in other hands", row.id);
        assert!(next.is_object());
        Ok((next.clone(), Some(row)))
    }

    pub fn unfinished(&self) -> Result<Vec<Unfinished>> {
        self.unfinished_at(now_ms()?)
    }

    pub fn unfinished_at(&self, pile_ms: u64) -> Result<Vec<Unfinished>> {
        let db = self.moment("HEAD")?;
        let mut runs = db.read::<Unfinished>(&db.merged.holding(UNFINISHED), [])?;
        let collecting = db.collecting(now_ms()?, false, &BTreeSet::new())?;
        for run in &mut runs {
            if let Some(&(_, due)) = collecting.by_run.get(&run.id)
                && due > pile_ms
            {
                run.after_ms = run.after_ms.max(due);
            }
        }
        assert!(runs.iter().all(|run| run.id > 0));
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        Ok(runs)
    }
}
