use super::*;
use database::{Reader, rows};
use symbiote_core::Candidate;
use symbiote_core::pile::{Collected, LISTED_MAX, Listed, leaves_ms, pile};

const READY: &str = "WITH HELD SELECT json_object('run', own.run,
        'scope', concat_ws(' ', run.record ->> '$.runtime', run.record ->> '$.run.base.branch'),
        'target', run.record ->> '$.run.target', 'harm', coalesce(bug.harm, 'medium'),
        'rule', (SELECT parent FROM line AS files WHERE files.id = bug.parent AND kind = 'files'),
        'since_ms', (SELECT min(added_ms) FROM line WHERE parent = bug.id AND kind = 'proof'),
        'is_urgent', json(iif(bug.harm IS 'critical', 'true', 'false')))
    FROM (SELECT run, body FROM line WHERE COLLECTED AND NOT (BEHIND)) AS own
    JOIN run ON run.id = own.run JOIN line AS bug ON bug.id = run.record ->> '$.run.bug'
    WHERE coalesce(json_array_length(own.body, '$.attempts.failures'), 0) = 0
        AND own.body ->> '$.step.repair.claim.existing' IS NULL
        AND bug.body ->> '$.update' IS NULL AND bug.body ->> '$.undo' IS NULL
        AND NOT EXISTS (SELECT 1 FROM line AS given WHERE given.kind = 'fix'
            AND given.parent = bug.id AND given.run IS NULL AND given.state = 'waiting')";
const LANDED: &str = "SELECT proof -> '$.candidate' FROM run
    WHERE id = ?1 AND json_array_length(proof, '$.candidate.proof.rest') > 0";
const APART: &str = "Reviewers refused one of the bugs that this patch repairs, and its part can't \
    be taken out by itself. Take out all that only serves that bug, and keep the rest as it is.";

pub(super) struct Cut {
    whole: Candidate,
    refused: Vec<usize>,
    fits: bool,
    told: Vec<(usize, String, String)>,
}

fn own_stages(run: &Trace) -> Result<&[journal::Stage]> {
    let made = run.stages.iter().rposition(|s| s.action == Action::Repair);
    let made = &run.stages[made.context("a list without a draft")?..];
    let end = made.iter().position(|s| s.action == Action::Publish);
    assert!(!made.is_empty());
    assert!(end != Some(0));
    Ok(&made[..end.unwrap_or(made.len())])
}

pub(crate) fn resting(db: &Reader, now_ms: u64) -> Result<BTreeSet<u64>> {
    let ready = db.read::<Collected>(&line::holding(READY), [])?;
    let rests = |run: &u64| now_ms < leaves_ms(&ready, *run, LISTED_MAX);
    let resting: BTreeSet<_> = ready.iter().map(|row| row.run).filter(rests).collect();
    assert!(now_ms > 0);
    assert!(resting.len() <= ready.len());
    Ok(resting)
}

fn waiting(db: &Saving<'_>, run: u64) -> Result<Option<(Trace, Row, Next)>> {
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

impl Cut {
    pub(super) fn of(
        round: &Round,
        (step, reply): (&mut Step, &mut Reply),
        sheet: &mut Sheet,
    ) -> Option<Self> {
        let Step::Review(whole) = &*step else {
            return None;
        };
        let bugs = whole.proof.rest.len() + 1;
        assert!(bugs <= LISTED_MAX);
        let refused = match &*reply {
            Reply::Review(false) => (0..bugs).collect(),
            Reply::Parted { refused, .. } => refused.clone(),
            _ => return None,
        };
        if bugs == 1 {
            return None;
        }
        let left = whole.part(&refused);
        let is_fit = |left: &Candidate| round.snapshot.kept_tests(&round.plan, &left.edit).is_ok();
        let cut = Self {
            whole: whole.clone(),
            fits: left.as_ref().is_some_and(is_fit),
            told: std::mem::take(&mut sheet.refused),
            refused,
        };
        if cut.refused.len() == bugs {
            return Some(cut);
        }
        if cut.refused.contains(&0) {
            cut.blame(0, &mut sheet.meter);
            sheet.correction = Some(json!({"review_summary": cut.why(0)}));
            (*step, *reply) = (Step::Review(whole.of(0)), Reply::Review(false));
        } else {
            *reply = cut.reply();
        }
        assert!(!cut.told.is_empty());
        Some(cut)
    }

    fn reply(&self) -> Reply {
        assert!(!self.refused.is_empty());
        assert!(self.refused.len() <= self.whole.proof.rest.len());
        Reply::Parted {
            refused: self.refused.clone(),
            fits: self.fits,
        }
    }

    fn why(&self, nr: usize) -> Vec<&String> {
        assert!(self.refused.contains(&nr));
        let own = self.told.iter().filter(|(at, ..)| *at == nr);
        let why: Vec<_> = own.map(|(_, _, why)| why).collect();
        assert!(why.len() <= self.told.len());
        why
    }

    fn blame(&self, nr: usize, meter: &mut Meter) {
        assert!(nr <= self.whole.proof.rest.len());
        for call in &mut meter.calls {
            let own = self.told.iter();
            let own = own.filter(|(_, by, _)| call.model.as_ref() == Some(by));
            let at: Vec<_> = own.map(|(at, ..)| *at).collect();
            if !at.is_empty() {
                let word = ["approved", "rejected"][usize::from(at.contains(&nr))];
                call.reason = Some(word.into());
            }
        }
        if self.refused.contains(&nr) && !self.told.is_empty() {
            let why = self.why(nr).into_iter().map(String::as_str);
            let why = why.collect::<Vec<_>>().join(" | ");
            let why = symbiote_core::clipped(&why, state::REASON_BYTES_MAX);
            meter.summary = Some(why.to_owned()).filter(|why| !why.is_empty());
        }
        assert!(meter.calls.iter().all(|call| call.calls.is_empty()));
    }

    fn label(&self, nr: usize) -> &'static str {
        assert!(nr <= self.whole.proof.rest.len());
        assert!(!self.fits || self.refused.len() <= self.whole.proof.rest.len());
        match self.refused.contains(&nr) {
            true => "rejected",
            false if self.fits => "approved",
            false => "parted",
        }
    }

    fn leads(&self, nr: usize) -> bool {
        assert!(nr > 0);
        let kept = (0..=self.whole.proof.rest.len()).find(|at| !self.refused.contains(at));
        assert!(kept.is_some() || self.refused.contains(&nr));
        kept == Some(nr)
    }

    pub(super) fn part(&self, attempts: &mut Attempts) {
        assert!(!self.fits);
        assert!(self.refused.len() <= self.whole.proof.rest.len());
        attempts.part(&self.whole, APART);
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

    pub(super) fn gather(&mut self, db: &Saving<'_>, repo: &Repo) -> Result<()> {
        let (id, base) = (self.ticket.id, &self.ticket.base);
        let Step::Repair(proof) = &self.next.step else {
            return Ok(());
        };
        if !proof.rest.is_empty() || !proof.is_plain() {
            return Ok(());
        }
        let mut ready = rows::<Collected>(db, &line::holding(READY), [])?;
        ready.retain(|row| self.plan.editable.contains_key(&row.target));
        if !ready.iter().any(|row| row.run == id) {
            return Ok(());
        }
        let mut rest = vec![];
        for run in pile(&ready, id, self.plan.max_files) {
            let Some((mut trace, _, next)) = waiting(db, run)?.filter(|_| run != id) else {
                continue;
            };
            let earlier = std::mem::replace(&mut trace.run.base, base.clone());
            let is_same = earlier.head == base.head;
            let is_kept = || {
                repo.moved(&trace, &earlier.head)
                    .is_ok_and(|m| m.is_empty())
            };
            if let (true, Step::Repair(proof)) = (is_same || is_kept(), next.step) {
                let target = trace.run.target.clone();
                rest.push(Listed { run, target, proof });
            }
        }
        assert!(rest.len() < LISTED_MAX);
        assert!(rest.iter().all(|one| one.run != id));
        if let Step::Repair(proof) = &mut self.next.step {
            proof.rest = rest;
        }
        Ok(())
    }

    pub(super) fn part(&self, db: &Saving<'_>, cut: &Cut) -> Result<Vec<u64>> {
        let host = journal::trace(db, self.ticket.id)?.context("missing trace")?;
        let stages = own_stages(&host)?;
        let count = cut.whole.proof.rest.len() + 1;
        let (mut over, mut shares) = (vec![], 0);
        for (one, nr) in cut.whole.proof.rest.iter().zip(1..) {
            let is_refused = cut.refused.contains(&nr);
            let due = is_refused || cut.leads(nr);
            let Some((mut run, row, mut next)) = waiting(db, one.run)?.filter(|_| due) else {
                continue;
            };
            run.share(stages, cut.label(nr), count, |meter| cut.blame(nr, meter));
            next.attempts.proves_again |= run.run.base != host.run.base;
            run.run.base.clone_from(&host.run.base);
            if is_refused {
                next.attempts.refused(&cut.whole.of(nr), cut.why(nr));
                let rounds = next.step.severity().rounds();
                over.extend((next.attempts.retries.repairs >= rounds).then_some(one.run));
            } else {
                run.changed.clone_from(&host.changed);
                let step = Step::Review(cut.whole.clone()).advance(cut.reply());
                next.step = step.map_err(|_| anyhow::anyhow!("a list without a next step"))?;
                if !cut.fits {
                    cut.part(&mut next.attempts);
                }
            }
            journal::save(db, &run)?;
            line::hold(db, row.id, 0)?;
            let row = line::take(db, row.id, one.run, now_ms()?)?;
            let kind = next.step.kind().context("a list without a next step")?;
            hand(db, &run.run, (&next, kind), Some(row))?;
            evidence(db, &run.run, &next.step)?;
            shares += 1;
        }
        assert!(shares < count);
        assert!(over.len() <= shares);
        let own = stages.len();
        journal::update(db, self.ticket.id, |run| {
            run.shared(own, shares, count);
            Ok(())
        })?;
        Ok(over)
    }
}

pub(crate) fn land(db: &Saving<'_>, id: u64) -> Result<()> {
    assert!(id > 0);
    let Some(whole) = rows::<Candidate>(db, LANDED, [id])?.pop() else {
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
        run.share(stages, "approved", rest.len() + 1, |_| ());
        run.run.base.clone_from(&host.run.base);
        run.run.proposal.clone_from(&host.run.proposal);
        run.changed.clone_from(&host.changed);
        run.delivery.clone_from(&host.delivery);
        journal::save(db, &run)?;
        let proof = json!({"run": run.run, "candidate": whole.of(nr)});
        journal::prove(db, one.run, &proof)?;
        state::end(db, run.run, Outcome::Landed)?;
        shares += 1;
    }
    journal::update(db, id, |run| {
        let end = run.stages.iter().rposition(|s| s.action == Action::Publish);
        let after = run.stages.len() - end.unwrap_or(run.stages.len());
        run.shared(stages.len() + after, shares, rest.len() + 1);
        Ok(())
    })
}
