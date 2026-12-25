use super::*;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use symbiote_engine::{BudgetStop, Work};

const REPAIR_MS: u64 = 40;
const LATE_MS: u64 = 100;
const PATIENCE_MS: u64 = 8_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Fault {
    None,
    Judge,
    Repair,
    JudgeAndRepair,
    Cancelled,
    Doubted,
    Overruled,
    Sandbox,
    Trial,
    Late,
    Rejected,
    Resumed,
}

pub(super) fn early_replay() -> Result<()> {
    for (fault, outcome, ahead, discarded) in [
        (Fault::None, Outcome::Ready, [3, 2], [0, 0]),
        (Fault::Judge, Outcome::Refuted, [3, 0], [3, 0]),
        (Fault::Repair, Outcome::Interrupted, [1, 0], [1, 0]),
        (Fault::JudgeAndRepair, Outcome::Refuted, [1, 0], [1, 0]),
        (Fault::Cancelled, Outcome::Refuted, [1, 0], [1, 0]),
        (Fault::Doubted, Outcome::Ready, [3, 2], [1, 0]),
        (Fault::Overruled, Outcome::Ready, [3, 2], [0, 0]),
        (Fault::Sandbox, Outcome::Interrupted, [1, 0], [1, 0]),
        (Fault::Trial, Outcome::Ready, [4, 2], [0, 0]),
        (Fault::Late, Outcome::Ready, [8, 4], [2, 2]),
        (Fault::Rejected, Outcome::Rejected, [7, 6], [0, 0]),
        (Fault::Resumed, Outcome::Ready, [2, 2], [0, 0]),
    ] {
        let early = replay(fault, true)?;
        let plain = replay(fault, false)?;
        assert_eq!(early.path["outcome"], json!(outcome), "{fault:?}");
        assert_eq!(early.path, plain.path, "{fault:?} left the usual path");
        if fault == Fault::Rejected {
            let mut rows = vec![json!(["bug", "files", null])];
            rows.push(json!(["proof", "bug", "rejected"]));
            rows.extend((0..3).map(|_| json!(["fix", "proof", "rejected"])));
            let listed = early.path["rows"].as_array().context("no rows")?;
            assert!(listed.ends_with(&rows), "{fault:?}: {listed:?}");
        }
        assert_eq!([early.ahead, plain.ahead], ahead, "{fault:?}");
        assert_eq!([early.discarded, plain.discarded], discarded, "{fault:?}");
        let kept = |run: &Attempt| run.calls - run.discarded;
        assert_eq!(kept(&early), kept(&plain), "{fault:?} repeated");
        let held = if fault == Fault::Late { 2 * LATE_MS } else { 0 };
        let expected = REPAIR_MS + held..PATIENCE_MS;
        assert!(
            expected.contains(&early.repair_ms),
            "{fault:?} waited wrongly"
        );
    }
    Ok(())
}

struct Attempt {
    path: Value,
    calls: usize,
    ahead: usize,
    discarded: usize,
    repair_ms: u64,
}

fn replay(fault: Fault, early: bool) -> Result<Attempt> {
    let case = sample(Runtime::Python);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    if fault == Fault::Resumed {
        let rejected = attempt(&repo, case, Fault::Rejected, early)?;
        assert_eq!(rejected.path["kept"], 1);
    }
    attempt(&repo, case, fault, early)
}

fn attempt(repo: &Repo, case: Sample, fault: Fault, early: bool) -> Result<Attempt> {
    let model = Answers {
        repo,
        case,
        fault,
        asked: vec![],
        ahead: 0,
        moot: Arc::default(),
    };
    let sandbox = Checks::new(case, fault);
    let mut pair = Pair {
        team: Team { model, sandbox },
        early,
    };
    crate::delivery::preflight(repo)?;
    let run = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    }
    .round(&mut pair)?
    .context("missing round")?;
    let trace = repo.inspect(run.ticket.id, false)?;
    assert!(is_dated(&trace["stages"]), "{fault:?} misdated a stage");
    let kept = |key: &str| trace[key].as_array().into_iter().flatten();
    let stages: Vec<_> = kept("stages").chain(kept("prior_attempts")).collect();
    let billed = || {
        let calls = stages.iter().map(|stage| &stage["meter"]["calls"]);
        let recalled = |c: &&Value| c["reason"] == "approved" && c["input_tokens"].is_null();
        calls
            .filter_map(Value::as_array)
            .flatten()
            .filter(move |c| !recalled(c))
    };
    let calls = pair.team.model.asked.len();
    let found = |stage: &&Value| stage["action"] == "hunt" && stage["result"] == "found";
    let is_over = !matches!(run.outcome, Outcome::Interrupted | Outcome::Refuted);
    let more = usize::from(is_over && stages.iter().any(found));
    assert_eq!(billed().count(), calls + more, "{fault:?} hid a call");
    let repairs = stages.iter().filter(|stage| stage["action"] == "repair");
    let steps = stages.iter().map(|s| [&s["action"], &s["result"]]);
    let health = &repo.report(1)?["health"];
    let rows = "SELECT json_array(row.kind, above.kind, row.outcome)
        FROM line AS row LEFT JOIN line AS above ON above.id = row.parent ORDER BY row.id";
    Ok(Attempt {
        path: json!({
            "outcome":run.outcome,
            "steps":steps.collect::<Vec<_>>(),
            "kept":open_bugs(repo, true)?.len(),
            "rows":repo.read::<Value>(rows, [])?,
            "blamed":[health["failed_by_model"], health["no_call"]],
        }),
        calls,
        ahead: pair.team.model.ahead,
        discarded: billed().filter(|c| c["reason"] == "discarded").count(),
        repair_ms: repairs
            .filter_map(|stage| stage["duration_ms"].as_u64())
            .min()
            .unwrap_or(REPAIR_MS),
    })
}

fn is_dated(stages: &Value) -> bool {
    let at = |step: &Value| step["started_ms"].as_u64();
    let end = |step: &Value| Some(at(step)? + step["duration_ms"].as_u64()?);
    let steps = stages.as_array().expect("no stages");
    let bumped = |call: u64| Some(call + steps.len() as u64);
    let mut asked = steps.iter().map(|s| (s, &s["meter"]["calls"][0]));
    let mut pairs = steps.iter().zip(&steps[1..]);
    asked.all(|(step, call)| at(call).is_none_or(|call| at(step) <= bumped(call)))
        && pairs.all(|(step, next)| step["action"] != "repair" || end(step) <= at(next))
}

struct Pair<'a> {
    team: Team<Answers<'a>, Checks>,
    early: bool,
}

impl Workers for Pair<'_> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        let read = matches!(step, Step::Repair(_)).then(|| snapshot.path().to_owned());
        self.team.sandbox.readers = read.into_iter().collect();
        self.team.execute(step, plan, snapshot, sheet)
    }
    fn execute_both(
        &mut self,
        plan: &Plan,
        now: Work<'_>,
        next: Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        if !self.early {
            return (self.execute(now.0, plan, now.1, now.2), None);
        }
        self.team.sandbox.readers = vec![now.1.path().to_owned(), next.1.path().to_owned()];
        self.team.execute_both(plan, now, next)
    }
    fn ask_on(
        &mut self,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
        claim: &symbiote_core::Claim,
    ) -> Result<()> {
        self.team.ask_on(plan, snapshot, sheet, claim)
    }
}

struct Answers<'a> {
    repo: &'a Repo,
    case: Sample,
    fault: Fault,
    asked: Vec<Action>,
    ahead: usize,
    moot: Arc<AtomicBool>,
}

impl Model for Answers<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let text = request["messages"].to_string();
            let action = if text.contains("Fix ONLY the single proven") {
                Action::Repair
            } else if text.contains("SKEPTICAL REFUTATION") {
                Action::Judge
            } else if text.contains("RAW PROPOSED") {
                Action::Review
            } else {
                Action::Hunt
            };
            let working = self.repo.working()?;
            assert_eq!(working.len(), 1);
            self.ahead += usize::from(working[0].action != action);
            let before = self.asked.iter().filter(|a| **a == action).count();
            if self.fault == Fault::Rejected && action == Action::Review && before < 4 {
                let again = text.contains("replaces it entirely");
                assert_eq!(again, before >= 2, "review {before} lost its place");
            }
            self.asked.push(action);
            if std::mem::take(&mut self.moot).load(Ordering::Relaxed) {
                return Err(BudgetStop("cancelled").into());
            }
            let usage = json!({"input_tokens":100,"output_tokens":20});
            Ok(metered_response(self.answer(action, before)?, usage))
        })
    }

    fn cancel_on(&mut self, moot: Arc<AtomicBool>) {
        if matches!(self.fault, Fault::Cancelled | Fault::Doubted) {
            self.moot = moot;
        }
    }

    fn run_parallel<T: Send>(
        &mut self,
        first: impl FnOnce(&mut Self) -> Result<T> + Send,
        second: impl FnOnce(&mut Self) -> Result<T> + Send,
    ) -> (Result<T>, Option<Result<T>>) {
        let is_outer = self.asked.last() == Some(&Action::Hunt);
        if is_outer && matches!(self.fault, Fault::Late | Fault::Overruled) {
            let ahead = second(self);
            return (first(self), Some(ahead));
        }
        if self.fault == Fault::Late {
            let (asked, ahead, moot) = Default::default();
            let mut other = Self {
                asked,
                ahead,
                moot,
                ..*self
            };
            let both = std::thread::scope(|scope| {
                let first = scope.spawn(|| first(&mut other));
                let second = second(self);
                (first.join().expect("a thread broke off"), Some(second))
            });
            self.asked.append(&mut other.asked);
            self.ahead += other.ahead;
            return both;
        }
        let answer = first(self);
        (answer, Some(second(self)))
    }
}

impl Answers<'_> {
    fn answer(&self, action: Action, before: usize) -> Result<Value> {
        let vote = |approve| {
            let reason = if approve { "supported" } else { "ambiguous" };
            json!({"approve":approve,"reason":reason})
        };
        let judge_faulty = matches!(
            self.fault,
            Fault::Judge | Fault::JudgeAndRepair | Fault::Cancelled
        );
        Ok(match action {
            Action::Repair => {
                std::thread::sleep(Duration::from_millis(REPAIR_MS));
                if matches!(self.fault, Fault::Repair | Fault::JudgeAndRepair) {
                    return Err(BudgetStop("cancelled").into());
                }
                let after = format!("{}{}", " ".repeat(before), self.case.after);
                edits(&[[self.case.path, self.case.before, &after]])
            }
            Action::Judge => {
                let doubted = matches!(self.fault, Fault::Doubted | Fault::Overruled);
                vote(!judge_faulty && (!doubted || before > 0))
            }
            Action::Review => vote(self.fault != Fault::Rejected),
            _ => json!({"finding":{"title":"upper bound","probe":self.case.probe}}),
        })
    }
}

pub(super) struct Checks {
    case: Sample,
    fault: Fault,
    suites: usize,
    readers: Vec<PathBuf>,
}

impl Checks {
    pub(super) fn new(case: Sample, fault: Fault) -> Self {
        assert_ne!(case.before, case.after);
        Self {
            case,
            fault,
            suites: 0,
            readers: vec![],
        }
    }
}

impl Sandbox for Checks {
    fn patience(&self) -> Duration {
        let late = self.fault == Fault::Late;
        Duration::from_millis(if late { LATE_MS } else { PATIENCE_MS })
    }
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        let source = |dir: &Path| fixture_text(dir.join(self.case.path));
        for reader in &self.readers {
            assert_eq!(source(reader)?, self.case.source, "shared snapshot");
        }
        let probe = if source(root)?.contains(self.case.before) {
            json!({"code":1,"output":"AssertionError: 12 != 9"})
        } else {
            json!({"code":0,"output":"SYMBIOTE_PASS"})
        };
        let suite = fixture_text(root.join(RUNNER))?.contains(r#"\"suite\":true"#);
        self.suites += usize::from(suite);
        ensure!(!suite || self.fault != Fault::Sandbox, "sandbox lost");
        let failures = match self.fault {
            Fault::Trial => 1,
            Fault::Late => 5,
            _ => 0,
        };
        let checks = !suite || self.suites > failures;
        if !checks && self.fault == Fault::Late {
            std::thread::sleep(Duration::from_millis(2 * LATE_MS));
        }
        let check = json!({"phase":"check","index":0,"code":u8::from(!checks),"duration_ms":1});
        let result = json!({
            "checks":checks,
            "probes":[probe, probe, probe],
            "timings":if suite { vec![check] } else { vec![] },
            "guards":[],
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}
