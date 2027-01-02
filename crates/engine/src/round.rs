mod attempts;
pub(crate) mod case;
pub(crate) mod head;
pub(crate) mod list;
pub(crate) mod next;
mod reading;
mod selection;

use super::*;
use acceptance::Recheck;
use attempts::Attempts;
use case::Case;
use database::{Mark, Saving};
use line::{Body, Bug, Draft, Progress, Row, SYMBIOTE};
use list::Cut;
use next::{Due, Next};
pub use next::{Flow, Unfinished, Working};
use project::planning::Planning;
use reading::Reading;
use selection::{Known, Selection};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use symbiote_core::line::{Kind, Order, Rank, Waiting};
use symbiote_core::pile::Listed;
use symbiote_core::schedule::{CutOff, Hunts, Pool, SLOTS, Slot, WORKERS_MAX};
use symbiote_core::{Claim, Lens, Proof, Slice, Stage, Verdict};

const HELD_MAX: usize = 2 * WORKERS_MAX;
const MISSES_MAX: usize = 3;
const PASSES_MAX: usize = 3;

pub type Held = BTreeMap<u64, Option<Box<Round>>>;

struct Pass {
    excluded: BTreeSet<u64>,
    retry: bool,
}

pub struct Task {
    pub run: u64,
    turn: Turn,
}

enum Turn {
    Step(Box<Round>),
    Recheck(Box<Recheck>),
    Ended(Box<Record>),
}

type Paused = (u64, Option<Action>, Rank, Option<Order>);

struct Look {
    now_ms: u64,
    line: line::Queue,
    paused: Vec<Paused>,
    ordinary_ms: Option<u64>,
    can_hunt: bool,
    late: [bool; SLOTS],
}

type Ground<'a> = Option<(Planning<'a>, Option<Mark>)>;

enum Tried {
    Row(Waiting),
    Run(u64),
}

pub struct Round {
    ticket: Ticket,
    plan: Plan,
    snapshot: Snapshot,
    next: Next,
    row: Option<Row>,
    supplied: Option<Row>,
}

impl Task {
    pub fn resource(&self) -> Option<(Slot, Pool)> {
        let slot = match &self.turn {
            Turn::Step(round) => Slot::of(round.next.step.action()?)?,
            Turn::Recheck(fix) => {
                let action = fix.action;
                assert!(action.is_check() || action == Action::Review);
                let pool = Slot::of(action)?.pool();
                assert_ne!(pool, Pool::Merge);
                return Some((Slot::Merge, pool));
            }
            Turn::Ended(_) => return None,
        };
        (slot.pool() != Pool::Merge).then_some((slot, slot.pool()))
    }
}

impl Turn {
    fn run(&self) -> u64 {
        let run = match self {
            Self::Step(round) => round.ticket.id,
            Self::Recheck(fix) => fix.id(),
            Self::Ended(run) => run.ticket.id,
        };
        assert!(run > 0);
        run
    }
}

impl Options<'_> {
    pub fn check_turn(&mut self, nth: u64, stage: Stage) {
        assert!(!self.can_ask && !self.urgent_only);
        assert!(!self.only_requested);
        self.checks = Some(true);
        self.hunts = match stage {
            Stage::Find => Hunts::Lead,
            Stage::Fix => Hunts::Follow,
        };
        self.turn = symbiote_core::schedule::ordinary_turn(nth).map(|_| stage);
    }

    fn may_ask(&self, rank: Rank) -> bool {
        assert!(!self.urgent_only || !self.can_ask);
        assert!(!self.urgent_only || self.turn.is_none());
        self.can_ask || self.urgent_only && rank == Rank::Urgent
    }
}

impl<'a> Controller<'a> {
    pub fn pick(&mut self, held: &mut Held, hunters: &[&str]) -> Result<Option<Task>> {
        let kept = held.iter().filter(|(_, round)| round.is_some());
        let kept: Vec<u64> = kept.map(|(run, _)| *run).collect();
        for run in kept.iter().rev().skip(HELD_MAX) {
            held.remove(run);
        }
        let _still = self.repo.hold_head()?;
        let Some(turn) = self.turn(held, hunters)? else {
            return Ok(None);
        };
        let run = turn.run();
        assert!(run > 0);
        let before = held.insert(run, None);
        assert!(before.is_none(), "run {run} is handed out twice");
        Ok(Some(Task { run, turn }))
    }

    fn turn(&mut self, held: &mut Held, hunters: &[&str]) -> Result<Option<Turn>> {
        assert!(held.keys().all(|run| *run > 0));
        for _ in 0..MISSES_MAX {
            let mut tried = None;
            let error = match self.next(held, hunters, &mut tried) {
                Err(error) => error,
                chosen => return chosen,
            };
            match tried {
                None => return Err(error),
                Some(Tried::Row(row)) => {
                    eprintln!("Row {} can't be taken: {error:#}", row.id);
                    self.repo.change(|db| line::missed(db, &row))?;
                }
                Some(Tried::Run(id)) => {
                    eprintln!("Run {id} can't go on: {error:#}");
                    let by = CutOff::Failed(now_ms()?);
                    assert!(id > 0);
                    self.repo.change(|db| state::leave(db, id, by))?;
                }
            }
        }
        anyhow::bail!("{MISSES_MAX} rows in a row can't be taken")
    }

    fn next(
        &mut self,
        held: &mut Held,
        hunters: &[&str],
        tried: &mut Option<Tried>,
    ) -> Result<Option<Turn>> {
        assert!(tried.is_none());
        let mut ground = None;
        let busy = held
            .iter()
            .filter_map(|(&run, slot)| slot.is_none().then_some(run));
        let mut pass = Pass {
            excluded: busy.collect(),
            retry: false,
        };
        for _ in 0..PASSES_MAX + 2 * symbiote_core::line::OPEN_MAX as usize {
            let chosen = self.choose(held, hunters, tried, &mut ground, &mut pass)?;
            let options = &mut self.options;
            if chosen.is_some() {
                return Ok(chosen);
            }
            *tried = None;
            if std::mem::take(&mut pass.retry) {
                continue;
            }
            if options.hunts == Hunts::Wait {
                options.hunts = Hunts::Follow;
                continue;
            }
            if options.turn.take().is_none() {
                return Ok(None);
            }
        }
        anyhow::bail!("the last pass left something out")
    }

    fn choose(
        &mut self,
        held: &mut Held,
        hunters: &[&str],
        tried: &mut Option<Tried>,
        ground: &mut Ground<'a>,
        pass: &mut Pass,
    ) -> Result<Option<Turn>> {
        if (self.options.stop)() || self.repo.is_paused()? {
            return Ok(None);
        }
        self.repo.rest(now_ms()?)?;
        let excluded = &pass.excluded;
        let is_out = |run: &u64| excluded.contains(run);
        let mut look = self.look(excluded)?;
        let begun = look.due(&self.options, None, &is_out);
        let urgent = Rank::Urgent;
        if look.fresh(begun) == Some(urgent)
            && let Some(round) = self.start(&mut look, hunters, urgent, tried, ground, excluded)?
        {
            return Box::new(round).begin(self, Rank::Urgent, hunters, pass);
        }
        if let Some((id, Rank::Urgent, _)) = begun {
            return self.go_on(held, (id, Rank::Urgent), hunters, tried, pass);
        }
        if let Some(fix) = self.recheck(&look, &is_out)? {
            return Ok(Some(Turn::Recheck(Box::new(fix))));
        }
        let ready = |stage| look.due(&self.options, stage, &is_out);
        let fix_leads = self.options.turn == Some(Stage::Fix)
            || self.options.checks == Some(true) && self.options.hunts == Hunts::Follow;
        if fix_leads && let Some((id, rank, _)) = ready(Some(Stage::Fix)) {
            return self.go_on(held, (id, rank), hunters, tried, pass);
        }
        let (hunts_lead, begun) = look.lead(&self.options, begun, &is_out);
        assert!(!hunts_lead || !look.late[Slot::Front as usize]);
        let due = match hunts_lead {
            true => ready(Some(Stage::Find)),
            false => begun,
        };
        assert!(due.is_none_or(|(run, ..)| !is_out(&run)));
        if let Some((rank, round)) = self.fresh_start(
            &mut look,
            hunters,
            tried,
            ground,
            excluded,
            (due, hunts_lead),
        )? {
            return Box::new(round).begin(self, rank, hunters, pass);
        }
        let Some((id, rank, _)) = due.or(begun) else {
            return self.idle(look, hunters, tried, ground, pass);
        };
        self.go_on(held, (id, rank), hunters, tried, pass)
    }

    fn fresh_start(
        &mut self,
        look: &mut Look,
        hunters: &[&str],
        tried: &mut Option<Tried>,
        ground: &mut Ground<'a>,
        excluded: &BTreeSet<u64>,
        (due, hunts_lead): (Option<Due>, bool),
    ) -> Result<Option<(Rank, Round)>> {
        assert!(due.is_none_or(|(run, ..)| !excluded.contains(&run)));
        assert!(!hunts_lead || !look.late[Slot::Front as usize]);
        let is_fast = self.options.turn.is_none();
        let mut first = look.fresh(due);
        for rank in [Rank::Urgent, Rank::Report, Rank::Asked, Rank::Own] {
            if rank == Rank::Own
                && first.is_none_or(|first| first >= rank)
                && due.is_none_or(|(_, r, _)| r >= rank)
                && let Some(round) = self.funded(look, hunters, ground).unwrap_or_else(|error| {
                    eprintln!("Left the funded search out: {error:#}");
                    None
                })
            {
                return Ok(Some((rank, round)));
            }
            if rank == Rank::Own && look.late[Slot::Front as usize] {
                break;
            }
            let open = due.is_none_or(|(_, old, order)| order.is_none() && old > rank);
            let open = open && (hunts_lead || !is_fast || rank != Rank::Own);
            if first == Some(rank) || first.is_none() && open {
                if let Some(round) = self.start(look, hunters, rank, tried, ground, excluded)? {
                    return Ok(Some((rank, round)));
                }
                if self.options.checks == Some(true) {
                    look.line
                        .offered
                        .retain(|row| !row.starts(rank, false, false));
                    first = look.fresh(due);
                }
            }
        }
        Ok(None)
    }

    fn recheck(&self, look: &Look, is_out: &impl Fn(&u64) -> bool) -> Result<Option<Recheck>> {
        let options = &self.options;
        assert!(options.checks != Some(true) || !options.can_ask);
        let may_check = options.rechecks && options.checks != Some(false);
        let may = [may_check, options.can_ask];
        if may == [false; 2] {
            return Ok(None);
        }
        let approvals = || {
            look.line
                .offered
                .iter()
                .filter(|row| row.kind == Kind::Approval)
        };
        let now = now_ms()?;
        let take = |urgent: bool| {
            let held = |run: &u64| {
                let allowed = |row: &Waiting| row.run == Some(*run) && (!urgent || row.is_urgent);
                is_out(run) || (urgent || options.only_requested) && !approvals().any(allowed)
            };
            self.repo.take_check(now, may, &held)
        };
        if approvals().any(|row| row.is_urgent)
            && let Some(fix) = take(true)
        {
            assert!(approvals().any(|row| row.run == Some(fix.id()) && row.is_urgent));
            return Ok(Some(fix));
        }
        let free = options.turn.is_none() || options.checks == Some(true);
        Ok(free.then(|| take(false)).flatten())
    }

    fn idle(
        &mut self,
        mut look: Look,
        hunters: &[&str],
        tried: &mut Option<Tried>,
        ground: &mut Ground<'a>,
        pass: &mut Pass,
    ) -> Result<Option<Turn>> {
        let options = &self.options;
        if options.checks == Some(true)
            || options.only_requested
            || options.turn.is_some()
            || look.late[Slot::Front as usize]
        {
            return Ok(None);
        }
        assert!(!self.options.only_requested);
        assert!(self.options.turn.is_none());
        let round = self.simulate(&look).unwrap_or_else(|error| {
            eprintln!("Left the simulator out: {error:#}");
            None
        });
        let round = match round {
            None => self.start(
                &mut look,
                hunters,
                Rank::Quiet,
                tried,
                ground,
                &pass.excluded,
            )?,
            round => round,
        };
        round.map_or(Ok(None), |round| {
            Box::new(round).begin(self, Rank::Quiet, hunters, pass)
        })
    }

    fn funded(
        &mut self,
        look: &Look,
        hunters: &[&str],
        known: &mut Ground<'a>,
    ) -> Result<Option<Round>> {
        let options = &self.options;
        let blocks = |row: &Waiting| {
            !row.is_behind
                && row.kind <= Kind::Bug
                && (row.rank == Rank::Report
                    || row.kind == Kind::Bug
                        && row
                            .harm
                            .is_none_or(|harm| harm >= symbiote_core::Severity::High))
        };
        if !look.can_hunt
            || options.only_requested
            || hunters.is_empty()
            || options.turn == Some(Stage::Fix)
            || look.late[Slot::Front as usize]
            || look.line.waiting.iter().any(blocks)
            || !look.line.seats.has(Action::Hunt)
        {
            return Ok(None);
        }
        for grant in options.grants {
            let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.outcome' IS NULL
                AND record ->> '$.run.search' IS NOT NULL AND record -> '$.run.search' = ?1
                LIMIT 1";
            let active = self
                .repo
                .read::<u64>(sql, [json!(grant.start).to_string()])?;
            if !active.is_empty() {
                continue;
            }
            let now = now_ms()?;
            let budget = self.repo.portion(grant, now, options.spent)?;
            if !budget.admitted {
                continue;
            }
            let ground = self.ground(known)?;
            let mut selection = grant.select(ground, hunters)?;
            selection.pool = Some(budget.hours.total);
            let mut plan = ground.general()?.clone();
            plan.hunter_model.clone_from(&selection.finder);
            assert!(plan.hunter_model.is_some());
            assert!(selection.row.is_none());
            return self.open(plan, Step::Hunt, selection).map(Some);
        }
        Ok(None)
    }

    fn go_on(
        &mut self,
        held: &mut Held,
        (id, rank): (u64, Rank),
        hunters: &[&str],
        tried: &mut Option<Tried>,
        pass: &mut Pass,
    ) -> Result<Option<Turn>> {
        assert!(id > 0);
        assert!(!pass.excluded.contains(&id));
        assert!(held.get(&id).is_none_or(Option::is_some));
        *tried = None;
        self.repo.seed()?;
        *tried = Some(Tried::Run(id));
        let (next, row) = self.repo.begun(id)?;
        let known = held.remove(&id).flatten();
        assert!(known.iter().all(|round| round.ticket.id == id));
        let run = self.repo.trace(id)?.context("missing trace")?;
        assert!(!run.is_pending());
        assert_eq!(run.run.id, id);
        let current = run.matches_rules(&self.repo.file_rules()?);
        if current && let Some(mut round) = known.filter(|round| json!(round.next) == next) {
            round.row = row;
            return round.begin(self, rank, hunters, pass);
        }
        let resume = current.then_some(next).context("file rules changed");
        let (plan, snapshot, next, rest) = match resume.and_then(|next| self.again(&run, next)) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                eprintln!("Run {id} can't go on: {error:#}");
                let ended = |db: &Saving<'_>| {
                    line::untried(db, &run.run)?;
                    state::finish(db, run.run, Outcome::Interrupted)
                };
                let ended = self.repo.change(ended)?;
                return Ok(Some(Turn::Ended(Box::new(ended))));
            }
        };
        let round = Round {
            ticket: run.run,
            plan,
            snapshot,
            next,
            row,
            supplied: None,
        };
        if round.next.step.action().is_none() {
            return Box::new(round).finish(self, &rest).map(Some);
        }
        assert!(rest.is_empty());
        Box::new(round).begin(self, rank, hunters, pass)
    }

    pub fn work(
        &mut self,
        task: Task,
        workers: &mut impl Workers,
    ) -> Result<ControlFlow<Record, Box<Round>>> {
        let resource = task.resource();
        let recheck = matches!(task.turn, Turn::Recheck(_));
        let started = std::time::Instant::now();
        let result = self.perform(task, workers);
        if let Some((slot, pool)) = resource {
            let finished = match &result {
                Ok(ControlFlow::Continue(_)) => true,
                Ok(ControlFlow::Break(run)) => run.outcome != Outcome::Interrupted,
                Err(_) => false,
            };
            let units = usize::from(finished && !recheck);
            let busy_ms = started.elapsed().as_millis() as u64;
            let saved = now_ms().and_then(|end| self.repo.spell(end, slot, pool, busy_ms, units));
            if saved.is_err() {
                eprintln!("Could not record worker time");
            }
        }
        result
    }

    fn perform(
        &mut self,
        task: Task,
        workers: &mut impl Workers,
    ) -> Result<ControlFlow<Record, Box<Round>>> {
        let id = task.run;
        assert!(id > 0);
        let done = match task.turn {
            Turn::Step(round) => round.run(self, workers)?,
            done => done,
        };
        let done = match done {
            Turn::Step(mut round) if matches!(round.next.step, Step::Publish(_)) => {
                assert!(round.ticket.id > 0);
                assert!(round.row.is_some());
                if (self.options.stop)()
                    || !round.enter(
                        self,
                        Action::Publish,
                        (false, None),
                        &[],
                        &mut BTreeSet::new(),
                    )?
                {
                    Turn::Step(round)
                } else {
                    round.run(self, workers)?
                }
            }
            done => done,
        };
        assert_eq!(done.run(), id);
        let done = match done {
            Turn::Step(round) => ControlFlow::Continue(round),
            Turn::Ended(run) => ControlFlow::Break(*run),
            Turn::Recheck(fix) => ControlFlow::Break(fix.work(self.repo, workers)?),
        };
        if let Err(error) = workers.tidy(&self.repo.project(), id) {
            eprintln!("Left copies of run {id} behind: {error:#}");
        }
        Ok(done)
    }

    fn again(&self, run: &Trace, next: Value) -> Result<(Plan, Snapshot, Next, Vec<Listed>)> {
        assert!(run.outcome.is_none());
        assert!(run.run.id > 0);
        let mut next: Next = serde_json::from_value(next).context("saved by another version")?;
        let is_heard = |db: &Saving<'_>| talk::has(db, run.run.id, "hunt");
        let is_lost = next.step == Step::Hunt && run.has_listed();
        let is_lost = is_lost && !self.repo.change(is_heard)?;
        ensure!(!is_lost, "the conversation of this hunt is gone");
        let row = run.run.bug.map(|bug| self.repo.row(bug)).transpose()?;
        let known = row.as_ref().and_then(|row| row.bug().ok()?.claim.as_ref());
        let claim = next.step.claim().or(known);
        let (plan, snapshot) = self.rebuild(run, claim, next.hunter.as_deref())?;
        let mut rest = next.check_fit(self.repo, run, &plan, &snapshot)?;
        if next.attempts.is_renewed && !matches!(next.step, Step::Publish(_)) {
            ensure!(plan.kept_test.is_ok(), "missing proof on the new base");
        }
        if matches!(next.step, Step::Repair(_))
            && next.attempts.retries.repairs >= next.step.severity().rounds()
            && !self.has_begun(run, &next.step, &plan)?
        {
            if run.stages.iter().any(|s| s.action == Action::Repair) {
                rest = next.step.rest().to_vec();
            }
            next.step = Step::Stop(Outcome::NoRepair);
        }
        Ok((plan, snapshot, next, rest))
    }

    fn has_begun(&self, run: &Trace, step: &Step, plan: &Plan) -> Result<bool> {
        assert!(!run.is_pending());
        assert_eq!(run.run.base, plan.base);
        let nth = (step, run.stages.len() + 1, plan);
        let origin = Origin::new(self.repo, (run.run.id, run.latest()), nth);
        Ok(!origin.begun()?.is_empty())
    }

    fn rebuild(
        &self,
        run: &Trace,
        claim: Option<&Claim>,
        hunter: Option<&str>,
    ) -> Result<(Plan, Snapshot)> {
        let found = self.repo.discover_base(run.run.base.clone(), run.runtime)?;
        let plan = self.repo.plan_for_run(found, run, claim, hunter)?;
        assert_eq!(plan.base, run.run.base);
        assert!(hunter.is_none() || plan.hunter_model.as_deref() == hunter);
        let snapshot = self.repo.snapshot(&plan)?;
        Ok((plan, snapshot))
    }

    fn look(&self, excluded: &BTreeSet<u64>) -> Result<Look> {
        let (now_ms, options) = (now_ms()?, &self.options);
        let (only_requested, is_fast) = (options.only_requested, options.turn.is_none());
        let which = (only_requested, is_fast);
        let db = self.repo.moment("HEAD")?;
        let mut look = Look {
            now_ms,
            late: [false; SLOTS],
            line: Repo::queue(
                &db,
                (now_ms, (options.pile_clock)()?),
                which,
                None,
                &[],
                excluded,
            )?,
            paused: Repo::paused(&db, now_ms, which)?,
            ordinary_ms: (!is_fast).then_some(now_ms),
            can_hunt: options.can_ask && Repo::hunts(&db, now_ms)? < options.hunts_per_day,
        };
        let mut latest_flow = None;
        if let Some(sample) = &options.flow
            && sample.get().is_none()
        {
            match look.flow(&db, options.servers) {
                Ok(flow) => {
                    latest_flow = Some(flow);
                    assert!(sample.set(flow).is_ok());
                }
                Err(_) => eprintln!("Could not measure the queue"),
            }
        }
        self.publish_shadow_pressure(&look, &db, latest_flow);
        let flow = options.flow.as_ref().and_then(|cell| cell.get());
        let flow = flow.filter(|_| options.checks != Some(true));
        look.late = flow.map_or([false; SLOTS], |flow| flow.late);
        assert!(options.checks != Some(true) || !look.late.contains(&true));
        if look.late[Slot::Front as usize] {
            look.paused.retain(|(_, step, rank, _)| {
                *rank != Rank::Own || step.and_then(Slot::of) != Some(Slot::Front)
            });
        }
        assert!(!options.only_proofs || options.checks == Some(true));
        if let Some(checks) = options.checks {
            look.line
                .offered
                .retain(|row| row.kind == Kind::Approval || row.step.is_check() == checks);
            look.paused
                .retain(|(_, action, ..)| action.is_some_and(Action::is_check) == checks);
            if checks {
                assert!(!options.can_ask && !options.urgent_only);
                assert!(!options.only_requested);
                if options.only_proofs {
                    look.line.offered.retain(|row| row.step != Action::Verify);
                    look.paused
                        .retain(|(_, action, ..)| *action != Some(Action::Verify));
                }
                return Ok(look);
            }
        }
        assert!(options.can_ask || !look.can_hunt);
        Ok(look)
    }

    fn publish_shadow_pressure(&self, look: &Look, db: &database::Reader, latest: Option<Flow>) {
        let Some(signal) = &self.repo.shadow_signal else {
            return;
        };
        let flow = latest.or_else(|| look.flow(db, self.options.servers).ok());
        if let Some(flow) = flow {
            let queued =
                flow.counts[Slot::Prove as usize][0] + flow.counts[Slot::Verify as usize][0];
            let due_recheck = self.repo.is_check_recheck_due(flow.at_ms);
            signal.publish(queued, due_recheck);
        }
        assert!(look.now_ms > 0);
        assert!(signal.now_ms() > 0);
    }

    fn simulate(&mut self, look: &Look) -> Result<Option<Round>> {
        if !look.line.seats.has(Action::Simulate) {
            return Ok(None);
        }
        let Some((runtime, slice)) = self.repo.slice()? else {
            return Ok(None);
        };
        let plan = self.repo.discover(Some(runtime))?;
        let plan = self.repo.plan_current(plan, runtime)?;
        assert_eq!(plan.recipe.runtime, runtime);
        assert!(plan.undo.is_none());
        let step = Step::Simulate(slice);
        self.open(plan, step, Selection::default()).map(Some)
    }

    fn start(
        &mut self,
        look: &mut Look,
        hunters: &[&str],
        rank: Rank,
        tried: &mut Option<Tried>,
        ground: &mut Ground<'a>,
        excluded: &BTreeSet<u64>,
    ) -> Result<Option<Round>> {
        let (line, can_ask, can_hunt) = (
            &look.line,
            self.options.may_ask(rank),
            look.can_hunt && self.options.hunts != Hunts::Wait,
        );
        assert!(can_ask || !can_hunt);
        let is_turn = rank == Rank::Quiet || rank == Rank::Own && self.options.turn.is_none();
        let is_open = can_ask && is_turn;
        let is_new = line.offered.iter().any(|row| {
            (row.rank <= rank || row.is_urgent()) && row.starts(rank, can_ask, can_hunt)
        });
        let is_idle = is_open && line.is_quiet(&BTreeSet::new(), can_hunt);
        assert!(rank >= Rank::Own || !is_idle);
        if !is_new && !is_idle {
            return Ok(None);
        }
        let ground = self.ground(ground)?;
        let options = &self.options;
        let which = (options.only_requested, options.turn.is_none());
        let may = (rank, can_ask, can_hunt, which);
        let mut selection = Selection::resolve(
            self.repo,
            ground,
            hunters,
            may,
            options.checks,
            tried,
            excluded,
        )?;
        let Some(step) = selection.start.take() else {
            *look = self.look(excluded)?;
            return Ok(None);
        };
        let plan = selection.plan.take().context("a step without a plan")?;
        assert_eq!(plan.base, ground.inventory.base);
        assert_eq!(plan.recipe.runtime, ground.runtime);
        self.open(plan, step, selection).map(Some)
    }

    fn ground<'b>(&self, known: &'b mut Ground<'a>) -> Result<&'b Planning<'a>> {
        let inventory = self.inventory()?;
        if let Some((ground, Some(mark))) = known.as_ref()
            && ground.inventory.base == inventory.base
            && ground.inventory.guidance == inventory.guidance
            && !mark.is_moved()?
        {
            assert_eq!(ground.runtime, inventory.selection());
        } else {
            let is_settled = self.repo.study(&inventory)?;
            let mark = self.repo.store().mark()?;
            let runtime = inventory.selection();
            let ground = Planning::new(self.repo, inventory, runtime, true)?;
            ground.general()?;
            assert_eq!(ground.runtime, runtime);
            *known = Some((ground, is_settled.then_some(mark)));
        }
        let (ground, _) = known.as_ref().context("no ground")?;
        assert!(
            ground
                .inventory
                .choices
                .iter()
                .any(|one| one.runtime == ground.runtime)
        );
        Ok(ground)
    }

    fn open(&mut self, plan: Plan, step: Step, mut selection: Selection) -> Result<Round> {
        assert!(step.action().is_some());
        assert!(selection.start.is_none());
        let ticket = Ticket {
            id: self.repo.last_run()? + 1,
            base: plan.base.clone(),
            target: plan.target.clone(),
            proposal: None,
            undo: plan.undo.clone(),
            bug: selection.bug,
            row: selection.row,
            search: selection.search.take(),
            pool: selection.pool,
            hunt: selection.hunt,
            finder: selection.finder.take(),
        };
        assert!(ticket.id > 0);
        let mut round = Round {
            ticket,
            snapshot: self.repo.snapshot(&plan)?,
            next: Next::first(&plan, step),
            row: None,
            supplied: None,
            plan,
        };
        round.reserve(self, selection)?;
        assert_eq!(round.ticket.base, round.plan.base);
        Ok(round)
    }

    fn inventory(&self) -> Result<Inventory> {
        let inventory = self.repo.discover(self.options.runtime)?;
        assert!(!inventory.choices.is_empty());
        if let Some(policy) = self.repo.delivery_policy()? {
            ensure!(
                !inventory.guidance.proposals_only && inventory.base.branch == policy.branch,
                "GitHub preflight changed"
            );
        }
        Ok(inventory)
    }
}

fn writer_ways(proof: &mut Proof, lead: &Trace, rest: &[Trace], sheet: &mut Sheet) {
    assert_eq!(proof.rest.len(), rest.len());
    assert!(sheet.meter.way_reports.is_empty());
    assert!(sheet.draft_members.is_empty());
    sheet.held = lead
        .run
        .bug
        .is_some_and(symbiote_core::economy::routing_draw);
    let runs = std::iter::once(lead).chain(rest);
    sheet.draft_members = runs.clone().map(|run| (run.run.id, run.run.bug)).collect();
    let others = proof.rest.iter_mut().map(|one| &mut one.proof.ways);
    let ways = std::iter::once(&mut proof.ways).chain(others);
    for (run, ways) in runs.zip(ways) {
        let Some(bug) = run.run.bug else {
            ways.clear();
            continue;
        };
        if !bug.is_multiple_of(2) {
            ways.clear();
        }
        sheet.meter.way_reports.push(journal::WayReport {
            bug,
            shown: !ways.is_empty(),
            open: vec![],
        });
    }
}

fn prepare_repair(
    repo: &Repo,
    lead: &Trace,
    rest: &[Trace],
    step: &mut Step,
    sheet: &mut Sheet,
) -> Result<()> {
    let Step::Repair(proof) = step else {
        return Ok(());
    };
    assert_eq!(proof.rest.len(), rest.len());
    assert!(sheet.draft.is_none());
    writer_ways(proof, lead, rest, sheet);
    after_refusal(repo, lead, rest, step, sheet)
}

struct DraftRecord {
    run: u64,
    at_ms: u64,
    end: String,
    actual: Option<String>,
    draft: Value,
    members: Vec<(u64, Option<u64>)>,
}

fn repair_end(step: &Step, reply: &Reply, sheet: &Sheet) -> Option<&'static str> {
    let (Step::Repair(_), Reply::Repair(Some(_))) = (step, reply) else {
        return None;
    };
    let bugs = step.rest().len() + 1;
    assert!(bugs <= symbiote_core::pile::LISTED_MAX);
    let refused: BTreeSet<usize> = sheet.refused.iter().map(|(nr, ..)| *nr).collect();
    assert!(refused.iter().all(|&nr| nr < bugs));
    if refused.is_empty() || refused.len() == bugs {
        None
    } else if refused.contains(&0) {
        Some("valid_other_lead")
    } else {
        Some("partial")
    }
}

fn draft_stage(
    trace: &Trace,
    pre_cut: Option<&'static str>,
) -> Option<(u64, String, Option<String>)> {
    let last = trace.stages.last()?;
    assert!(last.started_ms > 0);
    assert!(!last.result.is_empty());
    let end = match pre_cut {
        Some("valid_other_lead") => "valid_other_lead".to_owned(),
        Some("partial") if last.result == "proposed" => "partial".to_owned(),
        _ => last.result.clone(),
    };
    (last.action == Action::Repair).then(|| (last.started_ms, end, last.meter.model.clone()))
}

fn collect_draft(
    drafts: &mut Vec<DraftRecord>,
    run: u64,
    at: Option<(u64, String, Option<String>)>,
    draft: Option<Value>,
    members: Vec<(u64, Option<u64>)>,
) {
    let (Some((at_ms, end, actual)), Some(draft)) = (at, draft) else {
        return;
    };
    assert!(run > 0 && at_ms > 0);
    assert!(!end.is_empty() && !members.is_empty());
    drafts.push(DraftRecord {
        run,
        at_ms,
        end,
        actual,
        draft,
        members,
    });
}

fn save_drafts(repo: &Repo, drafts: Vec<DraftRecord>) {
    for mut record in drafts {
        if record.run == 0 || record.at_ms == 0 || record.members.is_empty() {
            continue;
        }
        let Some(told) = record.draft.as_object_mut() else {
            continue;
        };
        if let Some(actual) = record.actual {
            told.insert("actual".into(), json!(actual));
        }
        let rows: Vec<_> = record
            .members
            .iter()
            .map(|&(run, bug)| json!({"run": run, "bug": bug}))
            .collect();
        told.insert("members".into(), Value::Array(rows));
        told.insert("end".into(), json!(record.end));
        let sql = "INSERT OR REPLACE INTO draft (run, at_ms, told) VALUES (?1, ?2, ?3)";
        let write = repo.change(|db| {
            let saved = db.execute(
                sql,
                (
                    record.run,
                    record.at_ms,
                    serde_json::to_string(&record.draft)?,
                ),
            )?;
            assert_eq!(saved, 1);
            Ok(())
        });
        if let Err(error) = write {
            eprintln!("Draft telemetry skipped: {error:#}");
        }
    }
}

fn bug_refusals(db: &rusqlite::Connection, trace: &Trace) -> Result<usize> {
    let own = trace.refusals();
    let Some(bug) = trace.run.bug else {
        return Ok(own);
    };
    let row = line::row(db, bug)?;
    let runs = bugs::runs_on(db, bug)?;
    let tried = bugs::tried(db, &row, &runs)?;
    let total: usize = tried.iter().map(|run| run.refusals).sum();
    assert!(total >= own || row.tries == 0);
    let refusals = total.max(own);
    assert!(refusals >= own);
    Ok(refusals)
}

fn after_refusal(
    repo: &Repo,
    lead: &Trace,
    rest: &[Trace],
    step: &Step,
    sheet: &mut Sheet,
) -> Result<()> {
    assert!(sheet.exclude_models.is_empty());
    assert!(sheet.kin.is_none());
    assert!(rest.len() < symbiote_core::pile::LISTED_MAX);
    assert!(sheet.writers.is_empty());
    let db = repo.store().open()?;
    let mut run = lead;
    let mut grade = step.claim().and_then(|claim| claim.severity);
    let mut prior = bug_refusals(&db, lead)?;
    for (nr, member) in rest.iter().enumerate() {
        assert_ne!(member.run.id, lead.run.id);
        let rank = |trace: &Trace| {
            let refusals = trace.refusals();
            let can_change = symbiote_core::may_change_hands(trace.run.bug, refusals);
            let hand = trace.is_just_refused() && can_change;
            (refusals, hand, trace.has_draft())
        };
        if rank(member) > rank(run) {
            run = member;
            grade = step.rest()[nr].proof.claim.severity;
        }
        prior = prior.max(bug_refusals(&db, member)?);
        if let Some(case) = Case::saved(&db, member.run.id)? {
            let told = sheet.correction.get_or_insert_with(|| json!({}));
            let own = &mut told["members"][(nr + 1).to_string()];
            *own = json!({});
            case.tell(own);
        }
    }
    for (writer, level) in run.stages.iter().flat_map(journal::Stage::writers) {
        sheet.writers.push(writer.clone());
        sheet.level = level;
    }
    sheet.writers.dedup();
    let (last, refusals) = (sheet.writers.last(), run.refusals());
    let others = run.refused_by().filter(|model| Some(*model) != last);
    sheet.exclude_models = others.cloned().collect();
    sheet.refusals = prior;
    let keep = run.run.id == lead.run.id
        && step.severity() >= symbiote_core::Severity::High
        && finder(repo, run, sheet)?;
    if run.is_just_refused() {
        use symbiote_core::economy::Handoff;
        let hand = if let Some(bug) = run.run.bug
            && grade >= Some(symbiote_core::Severity::High)
            && run.run.undo.is_none()
            && draw_writer(repo, lead, rest, bug)?
        {
            Some(Handoff::Chance)
        } else if keep {
            (refusals == symbiote_core::bug::FINDER_REFUSALS).then_some(Handoff::Fresh)
        } else {
            symbiote_core::may_change_hands(run.run.bug, refusals).then_some(Handoff::Value)
        };
        if let Some(hand) = hand {
            let kin = [repo.finders(run)?, repo.writers(run)?].concat();
            sheet.kin = Some((hand, kin));
        }
    }
    let is_out = |model| sheet.exclude_models.contains(model);
    assert!(!sheet.writers.last().is_some_and(is_out));
    assert!(sheet.kin.is_none() || run.is_just_refused());
    Ok(())
}

fn draw_writer(repo: &Repo, lead: &Trace, rest: &[Trace], bug: u64) -> Result<bool> {
    let (by_chance, probability) = symbiote_core::economy::refusal_draw(bug);
    let members = std::iter::once(lead).chain(rest);
    let fixes = members.filter(|run| run.run.undo.is_none());
    let bugs = Vec::from_iter(fixes.filter_map(|run| run.run.bug));
    assert!(bugs.contains(&bug));
    assert!(lead.is_pending());
    assert!(probability > 0.0 && probability <= 1.0);
    assert!(rest.len() < symbiote_core::pile::LISTED_MAX);
    let draw = journal::Draw {
        started_ms: lead.latest(),
        drawn: bug,
        bugs,
        by_chance,
        probability,
    };
    let sql = "UPDATE run SET record = json_insert(record,
        '$.knobs.draws', json_array(), '$.knobs.draws[#]', json(?2)) WHERE id = ?1";
    repo.write(sql, (lead.run.id, serde_json::to_string(&draw)?))?;
    Ok(by_chance)
}

fn finder(repo: &Repo, run: &Trace, sheet: &mut Sheet) -> Result<bool> {
    let (Some(bug), Some(model)) = (run.run.bug, &run.run.finder) else {
        return Ok(false);
    };
    assert!(run.outcome.is_none());
    assert!(sheet.hunt.is_none());
    if !symbiote_core::bug::finder_turn(bug) {
        return Ok(false);
    }
    if let Some(writer) = sheet.writers.last() {
        let mut drafts = run
            .stages
            .iter()
            .filter(|s| s.action == Action::Repair && s.is_done());
        return Ok(writer == model && drafts.next_back().is_some_and(|s| s.meter.from_hunt));
    }
    let sql = "SELECT record FROM hunt_context WHERE bug = ?1 AND record ->> '$.model' = ?2";
    sheet.hunt = repo.read(sql, (bug, model))?.pop();
    Ok(false)
}

fn hand(
    db: &Saving<'_>,
    run: &Ticket,
    (next, kind): (&Next, Kind),
    above: Option<Row>,
) -> Result<u64> {
    let body = match kind {
        Kind::Proof => Body::Proof(json!(next)),
        _ => Body::Fix(json!(next)),
    };
    assert_eq!(body.kind(), kind);
    assert!(above.iter().all(|row| row.run == Some(run.id)));
    if let Some(row) = above.as_ref().filter(|row| row.body.kind() == kind) {
        let row = Row {
            body,
            ..row.clone()
        };
        line::write(db, &row, Some(0))?;
        return Ok(row.id);
    }
    let claim = next.step.claim().context("a step without a claim")?;
    let draft = Draft {
        parent: above.map(|row| row.id).or(run.bug),
        words: claim.title.clone(),
        body,
        added_by: next.attempts.writer(kind),
        run: Some(run.id),
    };
    line::add(db, &draft)
}

fn reviewed(run: &Trace) -> Option<bool> {
    assert!(run.run.proposal.is_none());
    assert_eq!(run.stages.last().map(|s| s.action), Some(Action::Verify));
    let mut same = true;
    for stage in run.stages.iter().rev().skip(1) {
        same &= stage.meter.reason.as_deref() != Some("shared_piece");
        match stage.action {
            Action::Repair => break,
            Action::Review if stage.result == "approved" => return Some(same),
            _ => same &= stage.result == "parted",
        }
    }
    None
}

fn evidence(db: &Saving<'_>, run: &Ticket, step: &Step) -> Result<()> {
    let proof = match step {
        Step::Prove(claim) => json!({"run": run, "claim": claim}),
        Step::Judge(proof) | Step::Repair(proof) => json!({"run": run, "proof": proof}),
        Step::Verify(candidate) => json!({"run": run, "candidate": candidate}),
        _ => return Ok(()),
    };
    assert!(run.id > 0);
    assert!(run.proposal.is_none());
    journal::prove(db, run.id, &proof)
}

fn is_overspent(db: &rusqlite::Connection, run: u64, next: &Step) -> Result<bool> {
    use symbiote_core::bug::{is_refused_out, nano_usd};
    let Step::Repair(proof) = next else {
        return Ok(false);
    };
    let rest = next.rest().iter().map(|one| (one.run, &one.proof));
    let (mut spent, mut limit, mut all_refused) = (0, 0, true);
    for (run, proof) in [(run, proof)].into_iter().chain(rest) {
        let run = journal::trace(db, run)?.context("missing trace")?;
        let bug = run.run.bug.context("repair without a bug")?;
        let runs = bugs::tried(db, &line::row(db, bug)?, &bugs::runs_on(db, bug)?)?;
        assert!(runs.iter().rev().skip(1).all(|run| run.outcome.is_some()));
        let harm = proof.claim.severity.unwrap_or_default();
        spent += nano_usd(&runs);
        limit += harm.limit_nano_usd();
        all_refused &= is_refused_out(&runs, harm);
    }
    assert!(limit > 0);
    Ok(spent >= limit || all_refused)
}

impl Round {
    pub fn twin(&self, repo: &Repo) -> Result<Self> {
        assert_eq!(self.plan.project, self.snapshot.repo.project());
        let mut plan = self.plan.clone();
        let mut snapshot = self.snapshot.twin(&plan)?;
        let mut next = self.next.clone();
        if let Some(origin) = next
            .attempts
            .approval
            .as_mut()
            .and_then(|sheet| sheet.origin.as_mut())
        {
            assert_eq!(origin.project, plan.project);
            origin.project = repo.project();
        }
        plan.project = repo.project();
        snapshot.repo = repo.clone();
        assert_eq!(plan.base, self.plan.base);
        Ok(Self {
            ticket: self.ticket.clone(),
            plan,
            snapshot,
            next,
            row: self.row.clone(),
            supplied: self.supplied.clone(),
        })
    }

    fn reserve(&mut self, controller: &mut Controller<'_>, selection: Selection) -> Result<()> {
        let is_code = self.plan.editable.contains_key(&self.plan.target);
        assert!(is_code || selection.row.is_some() || self.plan.update.is_some());
        if let Some(known) = selection.known {
            self.resume(known);
        }
        let mut run = Trace::new(&self.ticket)?;
        run.planned(&self.plan);
        let claim = self.next.step.claim();
        claim.into_iter().for_each(|claim| run.claimed(claim));
        assert!(!run.is_pending());
        controller.repo.change(|db| {
            journal::save(db, &run)?;
            if let Some(row) = selection.row {
                let row = line::take(db, row, run.run.id, now_ms()?)?;
                line::look_at(db, row, &self.plan)?;
            }
            let rules = self.plan.basis.iter().flat_map(|basis| &basis.rows);
            for rule in rules.skip(1) {
                line::take(db, rule.id, self.ticket.id, now_ms()?)?;
            }
            if let Some(bug) = self.ticket.bug {
                let row = line::take(db, bug, run.run.id, now_ms()?)?;
                assert_eq!(row.bug()?.undo, self.ticket.undo);
            }
            self.next.save(db, self.ticket.id)?;
            self.evidence(db, &self.next.step)
        })?;
        (controller.emit)(Event::Reserved {
            id: self.ticket.id,
            path: self.plan.target.clone(),
        });
        Ok(())
    }

    fn claim(&mut self, db: &Saving<'_>) -> Result<()> {
        let waiting = self.row.as_mut();
        if let Some(row) = waiting.filter(|row| row.state == Progress::Waiting) {
            assert_eq!(row.run, Some(self.ticket.id));
            *row = line::take(db, row.id, self.ticket.id, now_ms()?)?;
        }
        assert!(self.row.iter().all(|row| row.state == Progress::Taken));
        Ok(())
    }

    fn renew(&mut self, controller: &Controller<'_>, can_ask: bool) -> Result<(bool, Vec<Listed>)> {
        if self.plan.update.is_some()
            || !matches!(self.next.step, Step::Verify(_) | Step::Repair(_))
        {
            return Ok((false, vec![]));
        }
        let is_held = self.next.attempts.held.is_some();
        let (run, plan, snapshot) = match self.on_main(controller) {
            Ok(Some(moved)) => moved,
            Err(why) if is_held => return Err(why),
            _ => return Ok((false, vec![])),
        };
        let mut next = self.next.clone();
        let rest = next.check_fit(controller.repo, &run, &plan, &snapshot)?;
        let is_new = matches!(
            (&self.next.step, &next.step),
            (Step::Verify(_), Step::Repair(_))
        );
        if is_new && !is_held && !can_ask {
            return Ok((false, vec![]));
        }
        self.next = next;
        if matches!(self.next.step, Step::Stop(_)) {
            return Ok((false, rest));
        }
        let is_kept = plan.kept_test.is_ok();
        self.next.attempts.is_renewed |= is_kept;
        self.next.attempts.proves_again = true;
        assert_ne!(run.run.base, self.ticket.base);
        (self.ticket, self.plan, self.snapshot) = (run.run, plan, snapshot);
        Ok((true, vec![]))
    }

    fn on_main(&self, controller: &Controller<'_>) -> Result<Option<(Trace, Plan, Snapshot)>> {
        let (repo, earlier) = (controller.repo, &self.plan.base);
        let base = repo.base()?;
        if base.branch != earlier.branch || base.head == earlier.head {
            return Ok(None);
        }
        let mut run = repo.trace(self.ticket.id)?.context("missing trace")?;
        assert_eq!(&run.run.base, earlier);
        assert!(!run.is_pending());
        let step = &self.next.step;
        if matches!(step, Step::Repair(_)) && controller.has_begun(&run, step, &self.plan)? {
            return Ok(None);
        }
        run.run.base = base;
        repo.moved(&run, &earlier.head)?;
        let claim = self.next.step.claim();
        let (plan, snapshot) = controller.rebuild(&run, claim, self.next.hunter.as_deref())?;
        if let Some((claim, path)) = claim.and_then(|claim| Some((claim, claim.existing.as_ref()?)))
        {
            let test = bounded(&snapshot.path().join(path), PROBE_BYTES_MAX)?;
            ensure!(test == claim.probe.as_bytes(), "main has another test");
        }
        Ok(Some((run, plan, snapshot)))
    }

    fn renewed(&mut self, db: &Saving<'_>, trace: &mut Trace) -> Result<()> {
        let row = self.row.as_mut().context("a fix without its row")?;
        assert_eq!(Some(row.body.kind()), self.next.step.kind());
        if row.body.kind() == Kind::Fix {
            row.body = Body::Fix(json!(self.next));
            line::unused(db, row.id)?;
        } else {
            row.body = Body::Proof(json!(self.next));
        }
        line::write(db, row, None)?;
        trace.run.base.clone_from(&self.ticket.base);
        self.evidence(db, &self.next.step)
    }

    fn begin(
        mut self: Box<Self>,
        controller: &mut Controller<'_>,
        rank: Rank,
        models: &[&str],
        pass: &mut Pass,
    ) -> Result<Option<Turn>> {
        if self.next.step.action().is_none() {
            return self.finish(controller, &[]).map(Some);
        }
        let can_ask = controller.options.may_ask(rank);
        let is_open = |step: &Step| step.action().filter(|step| can_ask || step.is_free());
        let held_update = self.plan.update.is_some() && self.next.attempts.held.is_some();
        if held_update || is_open(&self.next.step).is_none() {
            return Ok(None);
        }
        if self.is_outdated(controller.repo)? {
            self.next.step = Step::Stop(Outcome::Stale);
            return self.finish(controller, &[]).map(Some);
        }
        let (is_moved, rest) = self.renew(controller, can_ask)?;
        let pruned = self.prune(controller.repo, models)?;
        if matches!(self.next.step, Step::Stop(_)) {
            return self.finish(controller, &rest).map(Some);
        }
        assert!(rest.is_empty());
        let Some(action) = is_open(&self.next.step) else {
            return Ok(None);
        };
        if action == Action::Repair && self.needs_queue(pruned.is_some()) {
            self.requeue(controller.repo, pruned)?;
        } else if self.enter(
            controller,
            action,
            (is_moved, pruned),
            models,
            &mut pass.excluded,
        )? {
            return Ok(Some(Turn::Step(self)));
        } else {
            assert!(pass.excluded.insert(self.ticket.id));
        }
        pass.retry = true;
        Ok(None)
    }

    fn enter(
        &mut self,
        controller: &mut Controller<'_>,
        action: Action,
        (is_moved, pruned): (bool, Option<list::Pruned>),
        models: &[&str],
        excluded: &mut BTreeSet<u64>,
    ) -> Result<bool> {
        let is_moved = is_moved || pruned.is_some();
        let (repo, id) = (controller.repo, self.ticket.id);
        assert!(id > 0);
        assert_eq!(self.next.step.action(), Some(action));
        let mut checked = self.compared(controller, models, excluded)?;
        let rest = self.next.step.rest();
        let retained = !rest.is_empty() && action == Action::Repair;
        let companions = if checked.paths.is_some() {
            checked.paths.take()
        } else if is_moved || retained || action == Action::Publish {
            let runs = rest.iter().map(|one| one.run);
            let all = repo.companions(&self.plan, id, runs, None)?;
            if retained && rest.iter().any(|one| !all.paths.contains_key(&one.run)) {
                return Ok(false);
            }
            Some(all)
        } else {
            None
        };
        let is_begun = repo.change(|db| {
            if repo.is_paused()? || retained && !self.retained(db, &controller.options, excluded)? {
                return Ok(false);
            }
            let left = self.gather(db, &mut checked, &controller.options, excluded)?;
            if action == Action::Repair
                && left.is_none()
                && self.supplied.is_none()
                && self.next.step.rest().is_empty()
            {
                return Ok(false);
            }
            self.claim(db)?;
            self.drop_row(db, Outcome::Stale, false)?;
            let is_list = !self.next.step.rest().is_empty();
            journal::update(db, id, |trace| {
                if let Some(old) = pruned {
                    self.removed(db, trace, old)?;
                }
                if let Some((left, key)) = left {
                    trace.left = Some(left);
                    trace.pile = Some(key);
                }
                if is_moved || action == Action::Repair && is_list {
                    self.renewed(db, trace)?;
                }
                if let Some(companions) = companions {
                    companions.save(db, trace, self.next.step.rest())?;
                }
                trace.begin(action)
            })?;
            Ok(true)
        })?;
        if is_begun {
            (controller.emit)(Event::Dispatch { id, action });
        } else {
            excluded.extend(checked.changed);
        }
        assert!(self.ticket.proposal.is_none());
        Ok(is_begun)
    }

    fn run(
        mut self: Box<Self>,
        controller: &mut Controller<'_>,
        workers: &mut impl Workers,
    ) -> Result<Turn> {
        let repo = controller.repo;
        let run = repo.trace(self.ticket.id)?.context("missing trace")?;
        let (mut step, mut finders) = (self.next.step.clone(), repo.finders(&run)?);
        assert!(run.is_pending() && !matches!(step, Step::Stop(_)));
        let (mut members, mut writers) = (vec![], vec![]);
        for one in step.rest() {
            let member = repo.trace(one.run)?.context("missing trace")?;
            finders.extend(repo.finders(&member)?);
            members.push(member);
        }
        if matches!(step, Step::Judge(_) | Step::Review(_)) {
            writers = repo.authors(&run, step.rest())?;
            finders.extend(writers.iter().cloned());
        }
        let mut sheet = self.next.attempts.sheet(&step, finders);
        sheet.writers = writers;
        let reading = repo.brief(&run, &step, &self.plan, &mut sheet)?;
        sheet.asks_twice = step.asks_twice(run.run.bug);
        if matches!(step, Step::Verify(_)) {
            self.compare(repo, &run, &mut sheet)?;
        }
        let policy = repo.project_policy()?;
        sheet.fast = policy.as_ref().is_some_and(|p| p.automatic);
        if matches!(step, Step::Repair(_) | Step::Review(_)) {
            repo.remind(&run, &mut sheet)?;
        }
        if matches!(step, Step::Judge(_) | Step::Repair(_) | Step::Review(_)) {
            let own = (&run, &members[..]);
            repo.rank(&mut self.plan, workers.need(), step.severity(), own)?;
        }
        sheet.word = run.approved(Action::Judge).and_then(|judge| judge.effort);
        let nth = (&step, run.stages.len(), &self.plan);
        sheet.origin = Some(Origin::new(repo, (run.run.id, run.latest()), nth));
        let given = match step {
            Step::Repair(_) => self.supplied.take(),
            Step::Review(_) => repo.given(Kind::Approval, self.row.as_ref().map(|row| row.id))?,
            _ => None,
        };
        let ready = self.prepare(repo, &step);
        let result = ready.and_then(|()| match (&step, &given) {
            (_, Some(row)) => self.snapshot.hand_in(&self.plan, row, &mut sheet),
            (Step::Publish(candidate), _) => self.publish(repo, candidate),
            (Step::Simulate(slice), _) => self.simulate(repo, workers, (&step, slice), &mut sheet),
            _ => {
                prepare_repair(repo, &run, &members, &mut step, &mut sheet)?;
                let task = (&step, &self.plan, &mut sheet);
                self.snapshot
                    .execute(workers, task, (policy.as_ref(), None))
            }
        });
        match result {
            Ok(reply) => self.record(repo, reply, sheet, given, reading)?,
            Err(error) => {
                let run = self.leave(controller, &error, sheet)?;
                return Ok(Turn::Ended(Box::new(run)));
            }
        }
        match self.next.step {
            Step::Stop(_) => self.finish(controller, &[]),
            _ => Ok(Turn::Step(self)),
        }
    }

    fn compare(&self, repo: &Repo, run: &Trace, sheet: &mut Sheet) -> Result<()> {
        assert_eq!(run.run.id, self.ticket.id);
        assert!(sheet.changed_proofs.is_none());
        sheet.passed.clear();
        sheet.separated = sheet.proves_again && reviewed(run).is_some();
        sheet.changed_proofs = sheet.separated.then(Vec::new);
        sheet.baseline_before = repo.baseline(&self.plan)?;
        sheet.known = repo.known_on(&self.plan)?;
        Ok(())
    }

    fn prepare(&mut self, repo: &Repo, step: &Step) -> Result<()> {
        if let (Step::Hunt, Some(Search::Map), None) = (step, &self.ticket.search, self.ticket.bug)
        {
            self.plan.basis = Some(Basis {
                request: json!({"map":repo.search_map(&self.plan)?}),
                ..Basis::default()
            });
        }
        let (Step::Verify(fix) | Step::Review(fix) | Step::Publish(fix)) = step else {
            return Ok(());
        };
        if self.plan.update.is_none() || self.plan.installed.is_some() {
            return Ok(());
        }
        let change = fix
            .proof
            .update
            .as_deref()
            .context("an update without its change")?;
        self.snapshot.install(&mut self.plan, (change, &fix.edit))
    }

    fn simulate(
        &self,
        repo: &Repo,
        workers: &mut impl Workers,
        (step, slice): (&Step, &Slice),
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        assert!(slice.count > 0);
        assert!(self.ticket.row.is_none() && self.ticket.bug.is_none());
        if let Some(sha) = &slice.undone
            && !repo.can_undo(&self.plan, self.snapshot.path(), sha)?
        {
            return Ok(Reply::Simulate(Verdict::Skipped));
        }
        workers.execute(step, &self.plan, &self.snapshot, sheet)
    }

    fn publish(&self, repo: &Repo, candidate: &Candidate) -> Result<Reply> {
        assert!(self.ticket.proposal.is_none());
        let changes = self.snapshot.patched(&self.plan, &candidate.edit);
        let changes = changes.context("edit no longer matches")?;
        assert!(!changes.is_empty());
        assert!(changes.len() <= self.plan.files_max(candidate.edit.bugs()));
        let (id, run) = (self.ticket.id, repo.trace(self.ticket.id)?);
        let made_ms = run.context("missing trace")?.started_ms;
        let (branch, commit) = repo.publish(&self.plan.base, changes, id, made_ms)?;
        Ok(Reply::Publish { branch, commit })
    }

    fn focus(&mut self, repo: &Repo, sheet: &mut Sheet, claim: &Claim) -> Result<()> {
        if let Some(target) = sheet.target.take() {
            let runtime = self.plan.recipe.runtime;
            let inventory = repo.discover_base(self.plan.base.clone(), Some(runtime))?;
            let model = self.next.hunter.as_deref();
            self.plan = repo.plan_for_target(inventory, runtime, &target, None, model)?;
            self.snapshot = repo.snapshot(&self.plan)?;
            self.ticket.target = target;
        }
        self.plan.basis = None;
        self.plan.keep_to(claim);
        self.ticket.finder.clone_from(&sheet.meter.model);
        assert_eq!(self.plan.target, self.ticket.target);
        assert_eq!(self.plan.base, self.ticket.base);
        Ok(())
    }

    fn record(
        &mut self,
        repo: &Repo,
        mut reply: Reply,
        mut sheet: Sheet,
        given: Option<Row>,
        mut reading: Reading,
    ) -> Result<()> {
        assert!(self.ticket.proposal.is_none());
        if let (Step::Simulate(slice), Reply::Simulate(verdict)) = (&self.next.step, &reply) {
            repo.sliced(&self.plan, slice, verdict)?;
        }
        if let (None, None, Reply::Hunt(Some(claim))) = (self.ticket.row, self.ticket.bug, &reply) {
            self.focus(repo, &mut sheet, claim)?;
        }
        repo.recheck(&self.plan, &mut reply, &mut sheet)?;
        reading.observe(&self.plan, &self.snapshot, &sheet);
        let supplied = given.is_some();
        let observe = repo.shadow.as_ref();
        let shadow_step = observe.map(|_| self.next.step.clone());
        let mut shadow_out = ShadowEmit::None;
        let mut drafts = Vec::new();
        repo.change(|db| {
            reading.save(db, &sheet)?;
            if let Some(row) = given {
                let is_fit = !matches!(reply, Reply::Repair(None));
                let fix = line::hand_over(db, &row, self.ticket.id, is_fit)?;
                self.row = fix.or(self.row.take());
            } else {
                let place = (&self.plan, self.snapshot.probe_path.as_str());
                crate::replay::keep(db, self.ticket.id, place, &self.next.step, (&reply, &sheet))?;
            }
            let pending_ms = shadow_step
                .as_ref()
                .and_then(|_| shadow_pending_ms(db, self.ticket.id));
            let mut review_cap = match &shadow_step {
                Some(Step::Review(_)) => Some(ReviewCapture::new(
                    shadow_last_verify_ms(db, self.ticket.id),
                    pending_ms,
                    supplied,
                )),
                _ => None,
            };
            let mut result = Some((reply, sheet));
            while let Some((reply, sheet)) = result {
                result = self.result(db, reply, sheet, review_cap.as_mut(), &mut drafts)?;
            }
            if let Some(orig) = shadow_step {
                shadow_out = self.finish_shadow(orig, pending_ms, review_cap);
            }
            Ok(())
        })?;
        save_drafts(repo, drafts);
        if let Some(sender) = observe {
            match shadow_out {
                ShadowEmit::Send(event) => sender.send(event),
                ShadowEmit::Oversize => sender.counters().record_oversize(),
                ShadowEmit::Lost => sender.counters().record_lost(),
                ShadowEmit::None => {}
            }
        }
        Ok(())
    }

    fn apply_judge_severity(
        &self,
        db: &Saving<'_>,
        step: &mut Step,
        reply: &Reply,
        sheet: &Sheet,
    ) -> Result<()> {
        let (Step::Judge(proof), Reply::Judge(true)) = (step, reply) else {
            return Ok(());
        };
        let id = self.ticket.bug.context("judgment without a bug")?;
        let mut row = line::row(db, id)?;
        let is_own = row.run == Some(self.ticket.id);
        ensure!(is_own, "bug changed during judgment");
        let Body::Bug(bug) = &mut row.body else {
            anyhow::bail!("judgment on a non-bug row");
        };
        let (judged, known) = (sheet.meter.severity, bug.severity());
        proof.claim.severity = judged.or(proof.claim.severity).or(known);
        if known != proof.claim.severity || judged.is_some() && judged != bug.harm {
            bug.harm = proof.claim.severity;
            line::write(db, &row, None)?;
        }
        assert!(proof.claim.severity.is_some() || known.is_none());
        Ok(())
    }

    fn result(
        &mut self,
        db: &Saving<'_>,
        mut reply: Reply,
        mut sheet: Sheet,
        mut review_cap: Option<&mut ReviewCapture>,
        drafts: &mut Vec<DraftRecord>,
    ) -> Result<Option<(Reply, Sheet)>> {
        self.claim(db)?;
        let mut step = self.next.step.clone();
        self.apply_judge_severity(db, &mut step, &reply, &sheet)?;
        if self.next.attempts.reprove(&mut step, &reply, &mut sheet)? {
            self.evidence(db, &step)?;
        }
        let pre = review_cap
            .as_ref()
            .filter(|_| matches!(step, Step::Review(_)))
            .map(|_| PreReview::of(self.ticket.id, &step, &reply, &sheet));
        let pre_cut = repair_end(&step, &reply, &sheet);
        let cut = Cut::of(self, (&mut step, &mut reply), &mut sheet);
        if let (Some(cap), Some(pre)) = (review_cap.as_deref_mut(), pre) {
            cap.capture_seats(pre, cut.as_ref());
        }
        let is_parted = matches!(reply, Reply::Parted { fits: false, .. });
        let refused = refused_outcome(&step, &reply);
        let changed = self.changed(&step, &mut reply, &mut sheet);
        self.observe(db, &step, &mut reply, &mut sheet)?;
        self.adopt(db, &mut reply, &mut sheet)?;
        let revise = self
            .ticket
            .bug
            .and_then(|_| self.next.attempts.retry(&step, &reply, &sheet));
        let is_partial = sheet.meter.differential_pass || sheet.fast;
        let over = std::mem::take(&mut sheet.over);
        let is_review = matches!(step, Step::Review(_));
        if is_review && let Some(cap) = review_cap.as_deref_mut() {
            cap.capture_cost(&sheet.meter);
        }
        self.note(db, (&step, &reply), sheet, changed, pre_cut, drafts)?;
        if is_review && let Some(cap) = review_cap {
            cap.duration_ms = shadow_last_duration_ms(db, self.ticket.id);
        }
        talk::over(db, self.ticket.id, &over)?;
        if let Some(cut) = &cut {
            self.part(db, cut)?;
        }
        let is_cut = cut.is_some();
        let failed_verify = symbiote_core::pile::is_failed_verify(&step, &reply);
        self.next.step = match revise {
            Some(next) if !is_overspent(db, self.ticket.id, &next)? => next,
            _ => self.advance(db, step, reply, is_partial)?,
        };
        self.next.attempts.judge_anew(&self.next.step);
        if let Some(cut) = cut {
            cut.correct(is_parted, &mut self.next.attempts);
            evidence(db, &self.ticket, &self.next.step)?;
        }
        talk::keep(db, self.ticket.id, &self.next.step)?;
        let is_less = is_cut && matches!(self.next.step, Step::Verify(_));
        self.hand_on(db, refused, is_less, failed_verify)?;
        let is_judged = matches!(self.next.step, Step::Judge(_));
        assert!(!is_judged || self.row.is_some());
        let approval = self.next.attempts.approval.take_if(|_| is_judged);
        Ok(approval.map(|s| (Reply::Judge(true), s)))
    }

    fn finish_shadow(
        &self,
        orig: Step,
        pending_ms: Option<u64>,
        review_cap: Option<ReviewCapture>,
    ) -> ShadowEmit {
        assert!(self.ticket.id > 0);
        match orig {
            Step::Verify(_) => {
                let Step::Review(candidate) = &self.next.step else {
                    return ShadowEmit::None;
                };
                let Some(verify_ms) = pending_ms else {
                    return ShadowEmit::Lost;
                };
                ShadowEmit::Send(shadow::ShadowEvent::Verified(Box::new(
                    shadow::VerifiedEvent {
                        run: self.ticket.id,
                        verify_ms,
                        base: self.plan.base.clone(),
                        target: self.plan.target.clone(),
                        runtime: self.plan.recipe.runtime,
                        recipe: self.plan.recipe.clone(),
                        candidate: candidate.clone(),
                    },
                )))
            }
            Step::Review(candidate) => {
                let Some(cap) = review_cap else {
                    return ShadowEmit::None;
                };
                if cap.oversize {
                    return ShadowEmit::Oversize;
                }
                let (Some(verify_ms), Some(review_ms), Some(duration_ms)) =
                    (cap.verify_ms, cap.review_ms, cap.duration_ms)
                else {
                    return ShadowEmit::Lost;
                };
                if cap.seats.is_empty() {
                    return ShadowEmit::Lost;
                }
                assert_eq!(cap.seats.len(), candidate.proof.rest.len() + 1);
                ShadowEmit::Send(shadow::ShadowEvent::Reviewed(Box::new(
                    shadow::ReviewedEvent {
                        run: self.ticket.id,
                        verify_ms,
                        review_ms,
                        base: self.plan.base.clone(),
                        target: self.plan.target.clone(),
                        runtime: self.plan.recipe.runtime,
                        recipe: self.plan.recipe.clone(),
                        candidate,
                        seats: cap.seats,
                        review_duration_ms: duration_ms,
                        review_nano_usd: cap.nano_usd,
                        bills: cap.bills,
                    },
                )))
            }
            _ => ShadowEmit::None,
        }
    }

    fn observe(
        &mut self,
        db: &Saving<'_>,
        step: &Step,
        reply: &mut Reply,
        sheet: &mut Sheet,
    ) -> Result<()> {
        state::measured(db, &self.plan, sheet)?;
        let attempts = &mut self.next.attempts;
        let passed = attempts.held.as_ref().filter(|held| {
            let prefix = format!("{:?} ", self.plan.recipe.runtime);
            matches!(step, Step::Verify(_))
                && held
                    .strip_prefix(&prefix)
                    .is_some_and(|command| sheet.passed.iter().any(|ran| ran == command))
        });
        let passed = passed.cloned();
        attempts.observe(step, reply, sheet, &self.plan);
        if let Some(held) = passed
            && attempts.held.is_none()
            && matches!(reply, Reply::Verify { checks: true, .. })
            && sheet.shared.is_none()
            && !sheet.meter.differential_pass
        {
            assert_eq!(self.ticket.base, self.plan.base);
            assert!(sheet.passed.is_empty());
            state::release_held(db, &self.plan.base.head, &held)?;
        }
        Ok(())
    }

    fn drop_row(&mut self, db: &Saving<'_>, end: Outcome, is_cut: bool) -> Result<()> {
        let kind = match &self.next.step {
            Step::Hunt => Kind::Bug,
            step => step.kind().unwrap_or(Kind::Fix),
        };
        assert!(self.row.iter().all(|row| row.run == Some(self.ticket.id)));
        let is_out = |own: Kind| own > kind || is_cut && own == Kind::Fix;
        if let Some(fix) = self.row.take_if(|row| is_out(row.body.kind())) {
            line::done(db, &fix, end)?;
            self.row = line::open(db, self.ticket.id)?;
            if end == Outcome::Stale && kind < Kind::Fix {
                let proof = self.row.as_mut().context("missing proof")?;
                assert_eq!(proof.body.kind(), Kind::Proof);
                proof.body = Body::Proof(json!(self.next));
                line::write(db, proof, None)?;
            }
        }
        assert!(self.row.iter().all(|row| row.body.kind() <= kind));
        Ok(())
    }

    fn hand_on(
        &mut self,
        db: &Saving<'_>,
        refused: Outcome,
        is_cut: bool,
        failed_verify: bool,
    ) -> Result<()> {
        self.drop_row(db, refused, is_cut)?;
        let mut above = self.row.take();
        let kind = above.as_ref().map(|row| row.body.kind());
        let Some(kind) = self.next.step.kind().or(kind) else {
            return self.next.save(db, self.ticket.id);
        };
        let refresh = symbiote_core::pile::refreshes_proof(
            failed_verify,
            &self.next.step,
            self.ticket.undo.is_some(),
        );
        let retired = if refresh {
            let old = above.take().context("missing proof")?;
            assert_eq!(refused, Outcome::Regression);
            assert_eq!(old.body.kind(), Kind::Proof);
            assert_eq!(old.state, Progress::Taken);
            line::done(db, &old, Outcome::Regression)?;
            Some(old.id)
        } else {
            None
        };
        db.execute("DELETE FROM next WHERE run = ?1", [self.ticket.id])?;
        let id = hand(db, &self.ticket, (&self.next, kind), above)?;
        self.row = Some(line::row(db, id)?);
        assert!(retired.is_none_or(|old| id != old));
        assert!(self.row.iter().all(|row| row.run == Some(self.ticket.id)));
        assert!(self.row.iter().all(|row| row.state == Progress::Waiting));
        assert!(
            retired.is_none()
                || self
                    .row
                    .as_ref()
                    .is_some_and(|row| row.body.kind() == Kind::Proof)
        );
        Ok(())
    }

    fn note(
        &mut self,
        db: &Saving<'_>,
        (step, reply): (&Step, &Reply),
        mut sheet: Sheet,
        changed: Option<Vec<String>>,
        pre_cut: Option<&'static str>,
        drafts: &mut Vec<DraftRecord>,
    ) -> Result<()> {
        assert!(self.ticket.proposal.is_none());
        if let (Step::Repair(_), Some(bug)) = (step, self.ticket.bug) {
            db.execute("DELETE FROM hunt_context WHERE bug = ?1", [bug])?;
        }
        if reply.repair_failed()
            && let Some(why) = &sheet.meter.summary
        {
            let all = step.rest().iter().zip(1..);
            let all = all.map(|(one, nr)| (one.run, nr, why.clone()));
            Case::keep(db, step, &Vec::from_iter(all), &mut sheet.shown)?;
        }
        if let (Step::Publish(fix), Reply::Publish { branch, commit }) = (step, reply) {
            self.ticket.proposal = Some(Proposal {
                title: fix.proof.claim.title.clone(),
                branch: branch.clone(),
                commit: commit.clone(),
            });
        }
        let is_published = matches!(step, Step::Publish(_));
        assert_eq!(self.ticket.proposal.is_some(), is_published);
        let sealed = is_published.then(|| bill::candidate(db, self.ticket.id));
        let sealed = sealed.transpose()?;
        assert!(sealed.iter().all(|known| known["proof"].is_object()));
        let draft = sheet.draft.take();
        let draft_members = std::mem::take(&mut sheet.draft_members);
        let mut saved_draft = None;
        journal::update(db, self.ticket.id, |trace| {
            trace.run.clone_from(&self.ticket);
            if !trace.is_pending() {
                let action = step.action().context("terminal step")?;
                trace.begin(action)?;
            }
            trace.measured(sheet, Ok(reply))?;
            saved_draft = draft_stage(trace, pre_cut);
            if let Some(changed) = changed {
                trace.changed = changed;
            }
            if let (Step::Publish(fix), Some(known)) = (step, &sealed) {
                ensure!(
                    Candidate::deserialize(known)? == *fix,
                    "another fix was saved"
                );
                trace.seal = Some(acceptance::seal(&self.ticket, known, trace)?);
            }
            Ok(())
        })?;
        collect_draft(drafts, self.ticket.id, saved_draft, draft, draft_members);
        Ok(())
    }

    fn advance(
        &mut self,
        db: &Saving<'_>,
        step: Step,
        reply: Reply,
        is_partial: bool,
    ) -> Result<Step> {
        if !is_partial && matches!(reply, Reply::Verify { checks: true, .. }) {
            state::observed(db, &self.plan.key(), &[])?;
        }
        let is_hunt = matches!(step, Step::Baseline | Step::Hunt);
        let is_whole = !matches!(reply, Reply::Parted { .. } | Reply::Publish { .. });
        let rest = step.rest().to_vec();
        let approved = matches!(step, Step::Verify(_)) && step == self.next.step && {
            let run = journal::trace(db, self.ticket.id)?.context("missing check")?;
            reviewed(&run) == Some(true)
        };
        let next = step.advance_reviewed(reply, approved);
        let mut next = next.map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
        if is_hunt && self.ticket.row.is_some() {
            next = self.hunt_on(db, next)?;
        }
        if let (None, Step::Judge(proof)) = (self.ticket.bug, &next) {
            next = self
                .enter_proof(db, proof)?
                .map_or(Step::Stop(Outcome::Duplicate), |_| next);
        }
        if is_whole
            && let Step::Stop(end) = next
            && !rest.is_empty()
        {
            self.spent(db, &rest, end == Outcome::Rejected)?;
        }
        let is_ready = matches!(next, Step::Stop(Outcome::Ready));
        assert_eq!(is_ready, self.ticket.proposal.is_some());
        if let Step::Repair(proof) = &mut next {
            self.next.attempts.prepare_repair(proof);
        }
        self.evidence(db, &next)?;
        Ok(next)
    }

    fn finding(&self, claim: &Claim, target: Option<String>, finder: Option<String>) -> Bug {
        assert_eq!(self.ticket.target, self.plan.target);
        assert!(self.ticket.bug.is_none());
        Bug {
            target: target.or_else(|| Some(self.plan.target.clone())),
            runtime: Some(self.plan.recipe.runtime),
            claim: Some(claim.clone()),
            finder,
            hunt: Some(self.ticket.id),
            ..Bug::default()
        }
    }

    fn enter_proof(&mut self, db: &Saving<'_>, proof: &Proof) -> Result<Option<u64>> {
        assert!(self.ticket.bug.is_none());
        assert!(!proof.failure.is_empty());
        let id = self.ticket.id;
        let bug = self.finding(&proof.claim, None, self.ticket.finder.clone());
        let (_, Some(bug)) = bugs::list(db, &self.plan, bug, None)? else {
            return Ok(None);
        };
        line::take(db, bug, id, now_ms()?)?;
        self.ticket.bug = Some(bug);
        journal::update(db, id, |trace| {
            trace.run.clone_from(&self.ticket);
            Ok(())
        })?;
        Ok(Some(bug))
    }

    fn hunt_on(&self, db: &Saving<'_>, next: Step) -> Result<Step> {
        let run = journal::trace(db, self.ticket.id)?.context("missing trace")?;
        assert!(run.outcome.is_none());
        let last = run.stages.iter().rev();
        let duplicates = last.take_while(|s| s.result == "duplicate").count();
        let is_open = run.stages.len() < journal::STAGES_MAX
            && duplicates < symbiote_core::line::LOOKS_MAX as usize;
        let is_open = is_open && talk::has(db, self.ticket.id, "hunt")?;
        assert!(!is_open || self.ticket.row.is_some());
        Ok(next.hunt_on(is_open, run.has_listed()))
    }

    fn adopt(&mut self, db: &Saving<'_>, reply: &mut Reply, sheet: &mut Sheet) -> Result<()> {
        assert!(!reply.has_rows() || sheet.meter.model.is_some());
        if let Reply::Rows(answers) = reply {
            let model = sheet.meter.model.as_deref().unwrap_or(line::SYMBIOTE);
            return line::write_down(db, (&self.ticket, &self.plan), answers, model);
        }
        let map = matches!(self.ticket.search, Some(Search::Map));
        if self.ticket.bug.is_some() || self.ticket.row.is_none() && !map {
            return Ok(());
        }
        let claim = match &*reply {
            Reply::Hunt(Some(claim)) | Reply::Recurrence(claim) => claim,
            Reply::Hunt(None) if !map && !sheet.meter.calls.is_empty() => {
                return line::note_read(db, &self.ticket, &self.plan);
            }
            _ => return Ok(()),
        };
        assert!(self.ticket.proposal.is_none());
        let bug = self.finding(claim, sheet.target.take(), sheet.meter.model.clone());
        let parent = self.ticket.row.filter(|_| !map && !sheet.is_other);
        assert!(!map || bug.finder.is_some());
        assert!(!map || bug.hunt == Some(self.ticket.id));
        sheet.meter.summary = Some(claim.title.clone());
        match bugs::list(db, &self.plan, bug, parent)?.0 {
            Reply::Listed if matches!(reply, Reply::Recurrence(_)) => {}
            Reply::Listed => *reply = Reply::Listed,
            known => {
                sheet.meter.reason = Some("open_bug".into());
                *reply = known;
            }
        }
        Ok(())
    }

    fn evidence(&self, db: &Saving<'_>, step: &Step) -> Result<()> {
        assert_eq!(self.ticket.target, self.plan.target);
        assert_eq!(self.ticket.base, self.plan.base);
        evidence(db, &self.ticket, step)
    }

    fn leave(
        mut self: Box<Self>,
        controller: &mut Controller<'_>,
        error: &anyhow::Error,
        mut sheet: Sheet,
    ) -> Result<Record> {
        assert!(self.ticket.proposal.is_none());
        let (id, ticket) = (self.ticket.id, self.ticket.clone());
        let terminal = error
            .downcast_ref::<symbiote_core::dispatch::Fault>()
            .is_some_and(symbiote_core::dispatch::Fault::is_terminal);
        let advanced = !terminal
            && matches!(self.next.step, Step::Hunt | Step::Repair(_))
            && error.is::<symbiote_core::dispatch::Fault>()
            && sheet
                .meter
                .calls
                .iter()
                .any(|call| call.finish_reason.as_deref() == Some("tool_calls"));
        let by = if terminal {
            CutOff::Unfit
        } else {
            match &sheet.shared {
                Some(_) => CutOff::Paused(now_ms()?),
                None if advanced => CutOff::Stopped,
                None => BudgetStop::cut_off(error)?,
            }
        };
        assert!(!terminal || !advanced);
        assert!(!terminal || by == CutOff::Unfit);
        let mut drafts = Vec::new();
        let run = controller.repo.change(|db| {
            state::measured(db, &self.plan, &mut sheet)?;
            if let Some(command) = sheet.shared.take() {
                let fix = self.row.as_mut().context("a fix without its row")?;
                self.next.attempts.held = Some(format!("{:?} {command}", self.plan.recipe.runtime));
                fix.body = Body::Fix(json!(self.next));
                line::write(db, fix, None)?;
                sheet.meter.summary = Some(format!("Waits for a newer main: {error:#}"));
            }
            let over = std::mem::take(&mut sheet.over);
            self.note_error(db, id, sheet, error, &mut drafts)?;
            talk::over(db, id, &over)?;
            if let (Some(&Young(until_ms)), Some(bug)) = (error.downcast_ref(), ticket.bug) {
                let ended = state::finish(db, ticket, Outcome::Interrupted)?;
                line::hold(db, bug, until_ms)?;
                return Ok(ended);
            }
            let wrote = !over.is_empty() && talk::has(db, id, "derive")?;
            let hunting = matches!(self.next.step, Step::Hunt) && talk::has(db, id, "hunt")?;
            let paused = matches!(by, CutOff::Paused(_) | CutOff::Stopped);
            if wrote || hunting || ticket.bug.is_some() || paused {
                return state::leave(db, id, by);
            }
            state::finish(db, ticket, Outcome::Interrupted)
        })?;
        save_drafts(controller.repo, drafts);
        assert_eq!(run.outcome, Outcome::Interrupted);
        (controller.emit)(Event::Finished {
            run: Box::new(run.clone()),
        });
        Ok(run)
    }

    fn note_error(
        &self,
        db: &Saving<'_>,
        id: u64,
        mut sheet: Sheet,
        error: &anyhow::Error,
        drafts: &mut Vec<DraftRecord>,
    ) -> Result<()> {
        assert_eq!(id, self.ticket.id);
        let draft = sheet.draft.take();
        let draft_members = std::mem::take(&mut sheet.draft_members);
        let mut saved_draft = None;
        journal::update(db, id, |trace| {
            trace.measured(sheet, Err(error))?;
            saved_draft = draft_stage(trace, None);
            Ok(())
        })?;
        assert!(saved_draft.as_ref().is_none_or(|(at, _, _)| *at > 0));
        collect_draft(drafts, id, saved_draft, draft, draft_members);
        Ok(())
    }

    fn finish(self: Box<Self>, controller: &mut Controller<'_>, rest: &[Listed]) -> Result<Turn> {
        let (repo, id) = (controller.repo, self.ticket.id);
        let Step::Stop(outcome) = self.next.step else {
            anyhow::bail!("run {id} has another step to go")
        };
        assert_eq!(outcome == Outcome::Ready, self.ticket.proposal.is_some());
        assert!(rest.is_empty() || outcome == Outcome::NoRepair);
        let run = repo.trace(id)?.context("missing trace")?;
        let (is_ready, policy) = (outcome == Outcome::Ready, repo.delivery_policy()?);
        let is_approved = is_ready && (policy.is_none() || run.can_be_sent());
        let run = repo.change(|db| {
            if !rest.is_empty() {
                self.spent(db, rest, false)?;
            }
            if is_approved {
                repo.approve(db, &run, policy)?;
            }
            state::finish(db, self.ticket, outcome)
        })?;
        (controller.emit)(Event::Finished {
            run: Box::new(run.clone()),
        });
        Ok(Turn::Ended(Box::new(run)))
    }
}

fn refused_outcome(step: &Step, reply: &Reply) -> Outcome {
    let outcome = match step {
        _ if matches!(reply, Reply::Parted { .. }) => Outcome::Stale,
        Step::Judge(_) => Outcome::Unproven,
        Step::Review(_) => Outcome::Rejected,
        _ if *reply == Reply::Review(false) => Outcome::Rejected,
        _ => Outcome::Regression,
    };
    assert_ne!(outcome, Outcome::Ready);
    assert_ne!(outcome, Outcome::Landed);
    outcome
}

struct PreReview {
    members: Vec<u64>,
    reply: Reply,
    reasons: Vec<Option<String>>,
    unreal: Vec<usize>,
}

impl PreReview {
    fn of(run: u64, step: &Step, reply: &Reply, sheet: &Sheet) -> Self {
        assert!(run > 0);
        let width = step.rest().len() + 1;
        let mut members = Vec::with_capacity(width);
        members.push(run);
        members.extend(step.rest().iter().map(|one| one.run));
        let mut reasons = Vec::with_capacity(width);
        for nr in 0..width {
            let own = sheet
                .reasons
                .get(nr)
                .and_then(Clone::clone)
                .or_else(|| sheet.meter.reason.clone());
            reasons.push(own);
        }
        let unreal = sheet.unreal.iter().map(|(nr, _)| *nr).collect();
        assert_eq!(members.len(), width);
        assert_eq!(reasons.len(), width);
        Self {
            members,
            reply: reply.clone(),
            reasons,
            unreal,
        }
    }
}

enum ShadowEmit {
    None,
    Send(shadow::ShadowEvent),
    Oversize,
    Lost,
}

struct ReviewCapture {
    verify_ms: Option<u64>,
    review_ms: Option<u64>,
    supplied: bool,
    oversize: bool,
    seats: Vec<shadow::ReviewedSeat>,
    duration_ms: Option<u64>,
    nano_usd: Option<u64>,
    bills: Vec<shadow::ReviewBill>,
}

impl ReviewCapture {
    fn new(verify_ms: Option<u64>, review_ms: Option<u64>, supplied: bool) -> Self {
        assert!(verify_ms.is_none_or(|ms| ms > 0));
        assert!(review_ms.is_none_or(|ms| ms > 0));
        Self {
            verify_ms,
            review_ms,
            supplied,
            oversize: false,
            seats: Vec::new(),
            duration_ms: None,
            nano_usd: None,
            bills: Vec::new(),
        }
    }

    fn capture_seats(&mut self, pre: PreReview, cut: Option<&Cut>) {
        assert!(!pre.members.is_empty());
        assert_eq!(pre.members.len(), pre.reasons.len());
        let mut seats = Vec::with_capacity(pre.members.len());
        for (nr, (member, reason)) in pre.members.into_iter().zip(pre.reasons).enumerate() {
            let (verdict, ambiguity) = match cut {
                Some(cut) => match cut.label(nr) {
                    "approved" => (Some("approved"), self.supplied.then_some("supplied")),
                    "rejected" => (Some("rejected"), self.supplied.then_some("supplied")),
                    "parted" => (None, Some("parted")),
                    "invalid_probe" | "wrong_invariant" | "sources_disagree" => {
                        (None, Some("unreal"))
                    }
                    _ => (None, Some("other")),
                },
                None if pre.unreal.contains(&nr) => (None, Some("unreal")),
                None => match &pre.reply {
                    Reply::Review(true) => (Some("approved"), self.supplied.then_some("supplied")),
                    Reply::Review(false) => (Some("rejected"), self.supplied.then_some("supplied")),
                    Reply::InvalidProbe | Reply::WrongInvariant | Reply::SourcesDisagree => {
                        (None, Some("unreal"))
                    }
                    Reply::Parted { .. } => (None, Some("parted")),
                    _ => (None, Some("other")),
                },
            };
            seats.push(shadow::ReviewedSeat {
                member,
                verdict,
                reason,
                ambiguity,
            });
        }
        self.seats = seats;
    }

    fn capture_cost(&mut self, meter: &Meter) {
        assert!(self.bills.is_empty());
        match shadow::sum_meter_bills(meter) {
            Some((nano_usd, bills)) => {
                self.nano_usd = nano_usd;
                self.bills = bills;
            }
            None => {
                self.oversize = true;
                self.nano_usd = None;
                self.bills.clear();
            }
        }
        assert!(self.oversize || self.bills.len() == meter.bills().len());
    }
}

fn shadow_pending_ms(db: &Saving<'_>, run: u64) -> Option<u64> {
    assert!(run > 0);
    let sql = "SELECT CASE WHEN record ->> '$.duration_ms' IS NULL
               THEN CAST(record ->> '$.started_ms' AS INTEGER) END
               FROM stage WHERE run = ?1 ORDER BY nr DESC LIMIT 1";
    let found: Option<Option<u64>> = db.query_row(sql, [run], |row| row.get(0)).ok();
    let started = found.flatten();
    assert!(started.is_none_or(|ms| ms > 0));
    started
}

fn shadow_last_verify_ms(db: &Saving<'_>, run: u64) -> Option<u64> {
    assert!(run > 0);
    let sql = "SELECT CAST(record ->> '$.started_ms' AS INTEGER)
               FROM stage
               WHERE run = ?1 AND record ->> '$.action' = 'verify'
                 AND record ->> '$.duration_ms' IS NOT NULL
               ORDER BY nr DESC LIMIT 1";
    let found: Option<u64> = db.query_row(sql, [run], |row| row.get(0)).ok();
    assert!(found.is_none_or(|ms| ms > 0));
    found
}

fn shadow_last_duration_ms(db: &Saving<'_>, run: u64) -> Option<u64> {
    assert!(run > 0);
    let sql = "SELECT CAST(record ->> '$.duration_ms' AS INTEGER)
               FROM stage WHERE run = ?1 ORDER BY nr DESC LIMIT 1";
    let found: Option<u64> = db.query_row(sql, [run], |row| row.get(0)).ok();
    assert!(found.is_none_or(|ms| ms < u64::MAX));
    found
}
