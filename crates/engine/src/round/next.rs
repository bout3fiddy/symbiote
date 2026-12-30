use super::*;
use database::{Reader, rows};
use line::{Body, Row};
use symbiote_core::accept::Priority;
use symbiote_core::line::{Kind, Rank};
use symbiote_core::schedule::CutOff;
pub use symbiote_core::schedule::Unfinished;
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
    ) -> Result<()> {
        let (Step::Verify(fix) | Step::Review(fix) | Step::Publish(fix)) = &self.step else {
            return Ok(());
        };
        if fix.proof.update.is_none()
            && let Err(why) = snapshot.kept_tests(plan, &fix.edit)
        {
            assert!(run.outcome.is_none());
            assert_eq!(run.run.base, plan.base);
            self.attempts.untested(fix, &why);
            self.step = self.step.clone().untested();
            let drafts = list::drafts(&run.stages);
            let retries = usize::from(self.attempts.retries.repairs);
            if drafts.saturating_sub(retries) >= usize::from(symbiote_core::REPAIRS_MAX)
                || is_overspent(&repo.store().open()?, run.run.id, &self.step)?
            {
                self.step = Step::Stop(Outcome::NoRepair);
            }
        }
        Ok(())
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
        let left = left.cut_off(by);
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
    let left = left.cut_off(by);
    let sql = "UPDATE next SET cut_offs = ?2, after_ms = ?3 WHERE run = ?1";
    let saved = db.execute(sql, (run, left.cut_offs, left.after_ms))?;
    assert_eq!(saved, 1);
    Ok(!left.is_given_up())
}

impl Look {
    pub(super) fn due(
        &self,
        options: &Options,
        stage: Option<Stage>,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Option<(u64, Rank)> {
        let is_open = |step: Action, rank| options.may_ask(rank) || step.is_free();
        let is_turn = |step: Option<Action>, rank| {
            stage.is_none() || rank == Rank::Urgent || step.map(Action::stage) == stage
        };
        let begun = self.line.offered.iter();
        let begun = begun.filter(|row| matches!(row.kind, Kind::Proof | Kind::Fix));
        let mut due = Vec::from_iter(begun.filter_map(|row| {
            let rank = row.rank.min(Rank::Proven).with_urgent(row.is_urgent());
            let open = is_open(row.step, rank) && is_turn(Some(row.step), rank);
            open.then_some((row.run?, rank))
        }));
        for (run, step, rank) in &self.paused {
            let has_seat = |step| *rank == Rank::Urgent || self.line.seats.has(step);
            let is_open = step.is_none_or(|step| is_open(step, *rank) && has_seat(step));
            if is_open && is_turn(*step, *rank) {
                due.push((*run, *rank));
            }
        }
        assert!(due.len() <= self.line.offered.len() + self.paused.len());
        due.retain(|(run, _)| !is_out(run));
        assert!(due.iter().all(|(run, _)| *run > 0));
        due.into_iter().min_by_key(|(_, rank)| *rank)
    }

    pub(super) fn is_full(&self) -> bool {
        assert!(self.open_runs >= self.paused.len());
        self.open_runs >= state::HISTORY_MAX
    }
}

impl Repo {
    pub fn active_steps(&self) -> Result<Vec<(u64, Action)>> {
        let sql = "SELECT json_array(id, action) FROM working
            UNION ALL SELECT json_array(run, record ->> '$.action') FROM attempt
            WHERE record ->> '$.duration_ms' IS NULL";
        let steps = self.read::<(u64, Action)>(sql, [])?;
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
    ) -> Result<Vec<(u64, Option<Action>, Rank)>> {
        let sql = line::climbing(
            "SELECT coalesce(record ->> '$.run.bug', record ->> '$.run.row') FROM run
                WHERE id IN (SELECT id FROM unfinished WHERE after_ms <= ?1)",
            "SELECT json_array(run.id, unfinished.record -> '$.step',
                    CASE WHEN asked = 2 THEN 'report'
                        WHEN asked = 1 THEN 'asked'
                        WHEN run.record ->> '$.run.bug' IS NOT NULL THEN 'proven'
                        ELSE 'own' END, iif(run.record ->> '$.run.bug' IS NULL, NULL, up.harm),
                    coalesce(up.bug_ms, run.record ->> '$.started_ms'),
                    iif(run.record ->> '$.run.bug' IS NULL, 0, coalesce(is_urgent, 0)))
                FROM unfinished JOIN run USING (id) LEFT JOIN up ON up.parent IS NULL
                    AND up.id = coalesce(run.record ->> '$.run.bug', run.record ->> '$.run.row')
                WHERE after_ms <= ?1 AND (NOT ?2 OR asked IN (1, 2)) ORDER BY run.id",
        );
        type Paused = (u64, Value, Rank, Option<Severity>, u64, u8);
        let mut paused = db.read::<Paused>(&sql, (now_ms, only_requested))?;
        paused.sort_by_key(|(_, _, _, harm, since, _)| {
            Priority::on_turn(
                harm.unwrap_or_default(),
                *since,
                (!is_fast).then_some(now_ms),
            )
        });
        assert!(paused.len() <= state::HISTORY_MAX);
        assert!(paused.iter().all(|(run, ..)| *run > 0));
        let step = |step| serde_json::from_value::<Step>(step).ok()?.action();
        let paused = paused.into_iter();
        let paused = paused.filter(|(_, _, _, harm, _, urgent)| {
            is_fast || *urgent == 0 || *harm != Some(Severity::Critical)
        });
        let paused = paused.map(|(run, next, rank, .., is_urgent)| {
            (run, step(next), rank.with_urgent(is_fast && is_urgent > 0))
        });
        let paused = Vec::from_iter(paused);
        assert!(is_fast || paused.iter().all(|(.., rank)| *rank != Rank::Urgent));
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

    pub(super) fn open_runs(db: &Reader) -> Result<usize> {
        let sql = "SELECT id FROM working UNION SELECT id FROM unfinished
            UNION SELECT run FROM line
                WHERE state = 'waiting' AND kind IN ('proof', 'fix') AND run IS NOT NULL
                    AND body ->> '$.attempts.held' IS NULL";
        let sql = line::holding(&format!(
            "SELECT json_quote(id) FROM ({sql} AND NOT COLLECTED)"
        ));
        let runs = db.read::<u64>(&sql, [])?;
        assert!(runs.iter().all(|run| *run > 0));
        Ok(runs.len())
    }

    pub fn unfinished(&self) -> Result<Vec<Unfinished>> {
        let sql = line::holding(UNFINISHED);
        let runs = self.read::<Unfinished>(&sql, [])?;
        assert!(runs.iter().all(|run| run.id > 0));
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        Ok(runs)
    }
}
