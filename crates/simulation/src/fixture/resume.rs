use super::*;
use std::cell::Cell;
use std::collections::BTreeSet;
use symbiote_core::line::{Kind, STANDING};
use symbiote_core::schedule::Unfinished;
use symbiote_core::{Feedback, Severity};
use symbiote_engine::line::{AGENT, Progress};
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, KIMI, MODELS};

thread_local!(static STOP: Cell<bool> = const { Cell::new(false) });
const STEPS: [Action; 7] = [
    Action::Hunt,
    Action::Prove,
    Action::Judge,
    Action::Repair,
    Action::Verify,
    Action::Review,
    Action::Publish,
];

const TITLE: &str = "limit";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

type Spoiled = (Action, Option<&'static str>);

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Error,
    Restart,
    Stop,
}

#[derive(Clone, Copy, Debug)]
enum Past {
    Plain,
    Approved(usize),
    FoundAgain,
    OtherTest,
}

pub(super) fn interrupted_replay() -> Result<()> {
    let all = [
        carried_on_at_each_step,
        judged_after_all,
        cut_off_at_each_step,
        paused,
        paused_at_once,
        let_go,
        after_rest,
        paid_before_stop,
        missed,
        held_file,
        sleeping,
        outgrown_probe,
        costly_bug,
        saved_drafts,
        found_twice,
        spoiled_panel,
    ];
    abreast(&all, |part| part(sample(Runtime::Bun))).map(drop)
}

fn partner(repo: &Repo, case: Sample) -> Result<u64> {
    let before = repo.last_run()?;
    pair::waiting(repo, case)?;
    let run = repo.last_run()?;
    assert_eq!(run, before + 1);
    Ok(run)
}

fn younger_partner(repo: &Repo, case: Sample) -> Result<u64> {
    let run = partner(repo, case)?;
    let since = "UPDATE line SET added_ms = added_ms + ?1 WHERE run = ?2 AND kind = 'proof'";
    let wait = Severity::Low.wait_ms();
    assert!(wait > 0);
    assert_eq!(repo.write(since, (wait, run))?, 1);
    Ok(run)
}

fn partner_again(repo: &Repo, case: Sample, own: u64) -> Result<u64> {
    let later = symbiote_engine::now_ms()? + DAY_MS;
    let next = "UPDATE next SET after_ms = ?1 WHERE run = ?2";
    let row = "UPDATE line SET after_ms = ?1 WHERE run = ?2 AND state = 'waiting'";
    let held = repo.write(next, (later, own))? + repo.write(row, (later, own))?;
    assert!(held > 0, "nothing of run {own} waits");
    let run = partner(repo, case)?;
    assert!(run > own);
    wake(repo)?;
    Ok(run)
}

fn unfinished_beside(repo: &Repo, partner: u64) -> Result<Vec<Unfinished>> {
    let mut runs = repo.unfinished_at(later()?)?;
    let is_open = repo.inspect(partner, false)?["outcome"].is_null();
    assert!(is_open, "lost the partner");
    runs.retain(|run| run.id != partner || run.cut_offs > 0);
    Ok(runs)
}

fn carried_on_at_each_step(case: Sample) -> Result<()> {
    let steps: Vec<_> = (1..STEPS.len() - 1).collect();
    abreast(&steps, |at| {
        for end in [End::Error, End::Restart, End::Stop] {
            carried_on(case, *at, end)?;
        }
        Ok(())
    })
    .map(drop)
}

fn judged_after_all(case: Sample) -> Result<()> {
    use Action::{Judge, Prove, Repair, Review};
    use Outcome::{Refuted, Unproven};
    let ways = [
        (Prove, false, "supported", Outcome::Ready, Action::Publish),
        (Judge, true, "", Unproven, Prove),
        (Judge, false, "invalid_probe", Unproven, Judge),
        (Repair, false, "invalid_probe", Unproven, Review),
        (Repair, false, "wrong_behavior", Refuted, Review),
    ];
    abreast(&ways, |&(at, is_fixed, verdict, outcome, last)| {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        partner(&repo, case)?;
        repo.add_row(&found(case, None)?.draft())?;
        given_up(&repo, case, at, None)?;
        if is_fixed {
            let source = case.source.replace(case.before, case.after);
            fs::write(dir.path().join(case.path), source)?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "fixed"])?;
        }
        assert_eq!(finish(&repo, case, verdict)?, (outcome, last));
        let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
        let told = plan.advice.refuted_claims.first();
        let why = told.and_then(|claim| claim.reason.as_deref());
        assert_eq!(why, (outcome == Refuted).then_some(verdict));
        Ok(())
    })
    .map(drop)
}

fn carried_on(case: Sample, at: usize, end: End) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let partner = partner(&repo, case)?;
    repo.add_row(&found(case, Some(GLM))?.draft())?;
    let cut_off = stopped(&repo, case, STEPS[at], end, None);
    assert_eq!(cut_off.is_err(), end == End::Restart);
    if end == End::Error {
        let sql = "SELECT json_array(slot, pool, units) FROM spell ORDER BY rowid";
        let spells = repo.read::<[usize; 3]>(sql, [])?;
        let expected =
            (1..=at).map(|nr| [nr, usize::from(nr == 1 || nr == 4), usize::from(nr < at)]);
        let partner = [[1, 1, 1], [2, 0, 1]];
        assert_eq!(spells, Vec::from_iter(partner.into_iter().chain(expected)));
    }
    if end == End::Stop {
        assert!(repo.recover_workers()?.is_empty(), "a pause is no try");
    }
    let own = repo.last_run()?;
    let run = repo.inspect(own, false)?;
    assert!(repo.working()?.is_empty());
    assert!(run["outcome"].is_null());
    let lost = match end {
        End::Error => json!([[STEPS[at], "error"]]),
        End::Restart => json!([[STEPS[at], "interrupted"]]),
        End::Stop => json!([]),
    };
    assert_eq!(told(&run["prior_attempts"]), lost, "{at} {end:?}");
    let [left] = &unfinished_beside(&repo, partner)?[..] else {
        bail!("lost a run")
    };
    let cuts = u32::from(end != End::Stop);
    assert_eq!((left.id, left.cut_offs), (own, cuts));
    assert_eq!(left.after_ms > 0, end == End::Error);
    if end == End::Error {
        let now = symbiote_engine::now_ms()?;
        assert!(left.after_ms <= now + 2_000, "a long pause after {at}");
        reschedule(&repo, now + DAY_MS)?;
        assert!(round_of(&repo, case, "", 0).is_err(), "did not wait");
        wake(&repo)?;
    }
    let ahead = symbiote_engine::now_ms()? + DAY_MS;
    let sql = "UPDATE attempt SET record = json_set(record, '$.started_ms', ?1)";
    assert_eq!(repo.write(sql, [ahead])?, usize::from(end != End::Stop));
    let saved = saved_step(&repo, own)?;
    assert_eq!(saved["hunter"], GLM, "forgot who found it");
    let is_talk = saved.to_string().contains("\"Assistant\":");
    assert!(!is_talk, "kept a conversation: {at} {end:?}");
    let next = at + usize::from(end == End::Stop);
    let verdict = if next > 2 { "" } else { "supported" };
    let (run, actions) = round_of(&repo, case, verdict, 0)?;
    assert_eq!((run.ticket.id, run.outcome), (own, Outcome::Ready));
    assert_eq!(actions, STEPS[next..], "{at} {end:?}");
    let run = repo.inspect(own, false)?;
    let later = run["stages"].as_array().context("no stages")?[next - 1..].iter();
    let mut begun = later.map(|stage| stage["started_ms"].as_u64());
    let is_ahead = begun.all(|begun| begun > Some(ahead));
    assert_eq!(is_ahead, end != End::Stop, "numbers fell behind the clock");
    let done = told(&run["stages"]);
    let steps = done.as_array().into_iter().flatten().map(|step| &step[0]);
    assert_eq!(json!(steps.collect::<Vec<_>>()), json!(STEPS[1..]));
    assert_eq!(told(&run["prior_attempts"]), lost);
    assert!(unfinished_beside(&repo, partner)?.is_empty());
    Ok(())
}

fn saved_step(repo: &Repo, run: u64) -> Result<Value> {
    let sql = "SELECT record FROM next WHERE run = ?1 UNION ALL
        SELECT body FROM line WHERE run = ?1 AND state = 'waiting' AND kind IN ('proof', 'fix')";
    let mut saved = repo.read::<Value>(sql, [run])?;
    assert!(saved.len() <= 1, "a step in two places");
    saved.pop().context("nothing to go on with")
}

pub(super) fn saved_limits() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let other = Sample {
        path: "far/other.ts",
        probe: r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./other"
test("limit", () => expect(clampToMaximum(12, 9)).toBe(9))"#,
        ..case
    };
    intent::commit(&repo, other.path, Some(other.source))?;
    let left = partner(&repo, other)?;
    let mut bug = found(other, None)?;
    let claim = bug.claim.as_mut().context("missing claim")?;
    claim.severity = Some(Severity::Low);
    let id = repo.add_row(&bug.draft())?;
    let own = left + 1;
    stopped(&repo, other, Action::Judge, End::Stop, None)?;
    let later = symbiote_engine::now_ms()? + DAY_MS;
    let wait = "UPDATE line SET after_ms = ?1 WHERE kind = 'proof' AND run = ?2";
    assert_eq!(repo.write(wait, (later, own))?, 1);
    let ready_id = partner(&repo, case)? + 1;
    repo.add_row(&found(case, None)?.draft())?;
    stopped(&repo, case, Action::Review, End::Stop, None)?;
    let open: Vec<_> = repo.unfinished()?.iter().map(|run| run.id).collect();
    assert_eq!(open, [left, own, ready_id]);

    let rate = "UPDATE line SET body = json_set(body, '$.harm', 'high') WHERE id = ?1";
    assert_eq!(repo.write(rate, [id])?, 1);
    let more = "UPDATE line SET body = json_set(body, '$.attempts.retries.repairs', 4,
        '$.attempts.approved_proof.claim.severity', 'high',
        '$.step.repair.claim.severity', 'high') WHERE run = ?1 AND kind = 'proof'";
    assert_eq!(repo.write(more, [own])?, 1);
    let mut run = repo.inspect(own, true)?;
    run["evidence"]["proof"]["claim"]["severity"] = json!("high");
    let judge = &mut run["stages"][1]["meter"];
    judge["severity"] = json!("high");
    judge["calls"][0]["severity"] = json!("high");
    let draft = standings::stage("repair", "no_valid_edit", &[(ERGO, None, 1); 1800]);
    let stages = run["stages"].as_array_mut().context("missing stages")?;
    stages.extend(vec![draft; 4]);
    keep(&repo, &run)?;
    let (ready, actions) = next_round(&repo, case, "")?;
    assert_eq!((ready.ticket.id, ready.outcome), (ready_id, Outcome::Ready));
    assert_eq!(actions, [Action::Publish]);
    let merges = "SELECT json_quote(count(*)) FROM spell WHERE slot = 6 AND pool = 2";
    assert_eq!(repo.read::<u64>(merges, [])?, [0]);
    let saved = repo.inspect(own, false)?;
    assert!(saved.to_string().len() > 1024 * 1024);
    wake(&repo)?;
    let (ended, actions) = next_round(&repo, other, "")?;
    assert_eq!((ended.ticket.id, ended.outcome), (own, Outcome::NoRepair));
    assert!(actions.is_empty(), "paid for another draft");
    assert_eq!(json!(repo.above(id)?[0].bug()?)["harm"], "high");
    assert!(repo.inspect(own, false)?["stages"] == saved["stages"]);
    assert!(unfinished_beside(&repo, left)?.is_empty());
    assert_eq!(repo.approvals()?.len(), 1);
    rejected_draft(case)
}

fn rejected_draft(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let own = younger_partner(&repo, case)? + 1;
    let mut bug = found(case, None)?;
    bug.claim.as_mut().context("missing claim")?.severity = Some(Severity::Low);
    repo.add_row(&bug.draft())?;
    let cut = "CREATE TRIGGER cut BEFORE INSERT ON line WHEN new.kind = 'fix'
        BEGIN SELECT raise(ABORT, 'cut after the answer'); END";
    repo.write(cut, [])?;
    assert!(next_round(&repo, case, "supported").is_err());
    repo.write("DROP TRIGGER cut", [])?;
    assert_eq!(repo.recover_workers()?.len(), 1);
    let more = "UPDATE line SET body = json_set(body, '$.attempts.retries.repairs', 2),
        after_ms = 0 WHERE kind = 'proof' AND run = ?1";
    assert_eq!(repo.write(more, [own])?, 1);
    let (run, actions) = next_round(&repo, case, "regression")?;
    assert_eq!(actions, [Action::Repair, Action::Verify, Action::Review]);
    assert_eq!((run.ticket.id, run.outcome), (own, Outcome::Rejected));
    let saved = repo.inspect(run.ticket.id, false)?;
    let calls = &saved["stages"][2]["meter"]["calls"];
    assert_eq!(rows_of(calls).count(), 1);
    assert!(calls[0]["input_tokens"].is_null());
    Ok(())
}

fn cut_off_at_each_step(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let partner = partner(&repo, case)?;
    repo.add_row(&found(case, None)?.draft())?;
    let own = partner + 1;
    for at in &STEPS[1..STEPS.len() - 1] {
        stopped(&repo, case, *at, End::Error, None)?.context("missing run")?;
        let [left] = &unfinished_beside(&repo, partner)?[..] else {
            bail!("gave up a run that went on: {at:?}")
        };
        assert_eq!((left.id, left.cut_offs), (own, 1), "{at:?}");
        wake(&repo)?;
        if *at == Action::Repair {
            for _ in 0..3 {
                let task = intent::controller(&repo, &mut |_| {}).pick(&mut Held::new(), &[])?;
                let task = task.context("lost repair")?;
                assert_eq!(task.run, left.id);
                let word = repo.leave(task.run, None)?;
                assert!(repo.recover_workers()?.is_empty());
                drop(word);
                let next = Repo::open(dir.path())?;
                assert!(next.leaving()?.is_empty());
                assert_eq!(next.recover_workers()?, [left.id]);
                let [again] = &unfinished_beside(&next, partner)?[..] else {
                    bail!("updates ended a repair")
                };
                assert_eq!((again.id, again.cut_offs, again.after_ms), (left.id, 1, 0));
            }
        }
    }
    let (run, actions) = next_round(&repo, case, "")?;
    assert_eq!((run.ticket.id, run.outcome), (own, Outcome::Ready));
    assert_eq!(actions, STEPS[STEPS.len() - 2..]);
    Ok(())
}

fn paused(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let own = partner(&repo, case)? + 1;
    repo.add_row(&found(case, None)?.draft())?;
    crate::delivery::preflight(&repo)?;
    let mut team = Team {
        model: AnyStage(case, "supported"),
        sandbox: Disposable::new(case)?,
    };
    let mut held = Held::new();
    let mut begun = vec![];
    let mut emit = |event| {
        if let Event::Dispatch { action, .. } = event {
            begun.push(action);
        }
    };
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut emit,
    };
    for step in &STEPS[1..3] {
        let task = controller.pick(&mut held, team.models())?;
        let task = task.context("no work")?;
        let run = task.run;
        assert_eq!(run, own);
        assert_eq!(repo.working()?[0].action, *step);
        if *step == Action::Judge {
            assert_eq!(repo.pause(true)?, [run], "hid a step at work");
        }
        let ControlFlow::Continue(round) = controller.work(task, &mut team)? else {
            bail!("lost what {step:?} found")
        };
        held.insert(run, Some(round));
    }
    for mut held in [held, Held::new()] {
        assert!(repo.pause(true)?.is_empty() && repo.recover_workers()?.is_empty());
        let next = controller.pick(&mut held, team.models())?;
        assert!(next.is_none(), "went on in a pause");
    }
    assert_eq!(begun, STEPS[1..3]);
    assert!(repo.pause(false)?.is_empty());
    let (run, actions) = next_round(&repo, case, "")?;
    assert_eq!((run.ticket.id, run.outcome), (own, Outcome::Ready));
    assert_eq!(actions, STEPS[3..], "judged twice");
    assert!(repo.inspect(own, false)?["prior_attempts"].is_null());
    Ok(())
}

fn paused_at_once(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let hunt = partner(&repo, case)? + 1;
    crate::delivery::preflight(&repo)?;
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |event| {
            if let Event::Reserved { id, .. } = event {
                assert_eq!(id, hunt);
                assert!(repo.pause(true).expect("no pause").is_empty());
            }
        },
    };
    let next = controller.pick(&mut Held::new(), MODELS)?;
    assert!(next.is_none(), "began in a pause");
    assert!(repo.is_paused()?);
    assert!(repo.pause(false)?.is_empty());
    let (run, actions) = next_round(&repo, case, "supported")?;
    assert_eq!((run.outcome, &actions[..]), (Outcome::Ready, &STEPS[..]));
    assert_eq!(run.ticket.hunt, Some(hunt));
    assert_eq!(run.ticket.id, hunt + 1);
    let begin = "UPDATE stage SET record = json_remove(record, '$.duration_ms')
        WHERE run = ?1 AND nr = 0";
    let at_work = std::thread::scope(|scope| {
        let pause = repo.store().change(|db| {
            let pause = scope.spawn(|| repo.pause(true));
            let is_told = |_| {
                std::thread::sleep(MOMENT / 10);
                repo.is_paused().is_ok_and(|is_paused| is_paused)
            };
            assert!((0..100).any(is_told), "looked before it told");
            std::thread::sleep(MOMENT);
            assert_eq!(db.execute(begin, [hunt])?, 1);
            Ok(pause)
        })?;
        pause.join().expect("no answer")
    })?;
    assert_eq!(at_work, [hunt], "hid a step that began while it answered");
    Ok(())
}

pub(super) fn charge_repair(repo: &Repo, amount: u64) -> Result<()> {
    charge_run(repo, repo.last_run()?, amount)
}

pub(super) fn charge_run(repo: &Repo, run: u64, amount: u64) -> Result<()> {
    let trace = repo.inspect(run, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    let repair = stages
        .iter()
        .find(|s| s["action"] == "repair")
        .context("no repair")?;
    let attempt = repair["started_ms"].as_u64().context("no start")?;
    let bill = symbiote_engine::Bill {
        id: run,
        run,
        attempt,
        model: ERGO.into(),
        at_ms: attempt,
        ended_ms: attempt,
        charge: symbiote_core::request::Charge::Answered(amount),
    };
    assert_eq!(repo.enter(run, &[bill])?, [run]);
    Ok(())
}

fn paid_before_stop(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let partner = partner(&repo, case)?;
    let mut bug = found(case, None)?;
    bug.harm = Some(Severity::High);
    let id = repo.add_row(&bug.draft())?;
    for run in partner + 1..=partner + 2 {
        let stop = || stopped(&repo, case, Action::Verify, End::Error, None);
        assert_eq!(stop()?.context("no run")?.ticket.id, run);
        charge_repair(&repo, Severity::High.limit_nano_usd() / 2)?;
        for _ in 0..2 {
            wake(&repo)?;
            assert_eq!(stop()?.context("lost run")?.outcome, Outcome::Interrupted);
        }
        assert!(unfinished_beside(&repo, partner)?.is_empty());
    }
    let row = oldest(&repo)?;
    assert!(row.bug()?.rest_until_ms.is_some(), "lost the first bill");
    assert!(
        repo.offered(symbiote_engine::now_ms()?)?
            .iter()
            .all(|r| r.id != id)
    );
    Ok(())
}

fn after_rest(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    partner(&repo, case)?;
    let id = repo.add_row(&found(case, None)?.draft())?;
    for take in 1..=3 {
        assert_eq!(unmended(&repo, case)?, Outcome::NoRepair);
        charge_repair(&repo, Severity::High.limit_nano_usd())?;
        assert_eq!(oldest(&repo)?.takes, take);
        partner(&repo, case)?;
        let due = "UPDATE line SET after_ms = 0 WHERE id = ?1";
        assert_eq!(repo.write(due, [id])?, 1);
    }
    let attempts = repo.case_file(id)?["attempts"].clone();
    assert!(attempts.as_array().is_some_and(|a| !a.is_empty()));
    for _ in 0..3 {
        stopped(&repo, case, Action::Repair, End::Error, None)?.context("no run")?;
        wake(&repo)?;
    }
    let row = oldest(&repo)?;
    assert_eq!((row.state, row.takes - row.tries), (Progress::Waiting, 3));
    assert_eq!(repo.case_file(id)?["attempts"], attempts);
    let (run, actions) = next_round(&repo, case, "supported")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(
        !actions.contains(&Action::Hunt),
        "a hunt too many: {actions:?}"
    );
    Ok(())
}

struct Unmended(&'static str);

impl Model for Unmended {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            if payload["evidence"]["bugs"].is_array() {
                return Ok(response(json!({"edits":self.0})));
            }
            let told = payload["instructions"].as_str().context("untold")?;
            assert!(told.contains("SKEPTICAL REFUTATION"), "{told:.70}");
            let vote = json!({"approve":true,"reason":"supported","severity":Severity::High,
                "summary":"The limit is exceeded."});
            let usage = json!({"input_tokens":10,"output_tokens":5});
            Ok(metered_response(vote, usage))
        })
    }
}

fn unmended(repo: &Repo, case: Sample) -> Result<Outcome> {
    let mut team = Team {
        model: Unmended(case.path),
        sandbox: Disposable::new(case)?,
    };
    let run = intent::controller(repo, &mut |_| {}).round(&mut team)?;
    let run = run.context("no work")?;
    assert_eq!(run.ticket.id, repo.last_run()?);
    Ok(run.outcome)
}

fn let_go(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let partner = partner(&repo, case)?;
    let id = repo.add_row(&found(case, None)?.draft())?;
    for (nr, state, outcome) in [
        (1, Progress::Waiting, None),
        (2, Progress::Waiting, None),
        (3, Progress::Done, Some(Outcome::Interrupted)),
    ] {
        let run = partner + nr;
        for _ in 0..3 {
            let cut_off = stopped(&repo, case, Action::Repair, End::Error, None)?;
            assert_eq!(cut_off.context("missing run")?.ticket.id, run);
            wake(&repo)?;
        }
        let row = &repo.above(id)?[0];
        assert_eq!((row.state, row.outcome), (state, outcome), "{nr}");
        assert_eq!((u64::from(row.tries), row.run), (nr, Some(run)));
        assert!(unfinished_beside(&repo, partner)?.is_empty());
    }
    Ok(())
}

fn missed(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    for _ in 0..3 * STANDING.len() {
        let run = stopped(&repo, case, Action::Hunt, End::Error, None)?;
        assert!(run.is_some_and(|run| run.outcome == Outcome::Interrupted));
        repo.write("UPDATE line SET after_ms = 0", [])?;
    }
    let looks = repo.rows(Some(Kind::Files), None)?.into_iter();
    let ends: Vec<_> = looks.map(|row| (row.tries, row.outcome)).collect();
    assert_eq!(ends, [(3, Some(Outcome::Interrupted)); 2]);
    let again = stopped(&repo, case, Action::Hunt, End::Error, None)?;
    assert!(again.is_some(), "no other model looks where one gave up");
    Ok(())
}

fn sleeping(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    repo.add_row(&found(case, None)?.draft())?;
    stopped(&repo, case, Action::Judge, End::Error, None)?;
    let copies = "WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i < 51)
        INSERT INTO run SELECT i, json_set(record, '$.run.id', i), proof, written+i
        FROM run, n WHERE id = 1";
    assert_eq!(repo.write(copies, [])?, 50);
    let waiting = "INSERT INTO next (run, after_ms, record)
        SELECT id, ?1, ?2 FROM run WHERE id > 1";
    let later = symbiote_engine::now_ms()? + DAY_MS;
    reschedule(&repo, later)?;
    assert_eq!(
        repo.write(waiting, (later, saved_step(&repo, 1)?.to_string()))?,
        50
    );
    fs::write(dir.path().join("second.ts"), case.source)?;
    repo.git(&["add", "second.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "second"])?;
    let run = stopped(&repo, case, Action::Hunt, End::Error, None)?;
    assert_eq!(run.context("no free place")?.ticket.target, "second.ts");
    assert!(repo.unfinished()?.len() >= 50);
    Ok(())
}

fn held_file(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    repo.add_row(&found(case, None)?.draft())?;
    stopped(&repo, case, Action::Judge, End::Error, None)?;
    reschedule(&repo, symbiote_engine::now_ms()? + DAY_MS)?;
    fs::write(dir.path().join("second.ts"), case.source)?;
    repo.git(&["add", "second.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "second"])?;
    let run = stopped(&repo, case, Action::Hunt, End::Error, None)?;
    let run = run.context("missing run")?;
    assert_eq!((run.ticket.id, run.ticket.bug), (2, None));
    assert_eq!(run.ticket.target, "second.ts", "two runs on one file");
    let waits = || -> Result<Vec<(u64, u64)>> {
        let left = repo.unfinished()?;
        Ok(left.iter().map(|run| (run.id, run.after_ms)).collect())
    };
    let before = waits()?;
    assert!(matches!(before[..], [(1, 1..)]));
    assert!(stopped(&repo, case, Action::Hunt, End::Restart, None).is_err());
    let after = [&before[..], &[(3, 0)]].concat();
    assert_eq!(waits()?, after, "a restart cut another wait short");
    repo.write("UPDATE next SET record = '{}' WHERE run = 3", [])?;
    let run = next_round(&repo, case, "")?.0;
    let ended = (run.ticket.id, run.outcome);
    assert_eq!(ended, (3, Outcome::Interrupted), "another run first");
    Ok(())
}

pub(super) fn told(stages: &Value) -> Value {
    let stages = stages.as_array().map_or(&[][..], Vec::as_slice);
    let told = stages.iter().map(|s| json!([s["action"], s["result"]]));
    told.collect()
}

fn oldest(repo: &Repo) -> Result<symbiote_engine::line::Row> {
    let bugs = repo.rows(Some(Kind::Bug), None)?;
    let bug = bugs.into_iter().rfind(|row| row.words == TITLE);
    bug.context("no bug")
}

fn given_up(repo: &Repo, case: Sample, at: Action, spoiled: Option<Spoiled>) -> Result<u64> {
    let partner = repo.last_run()?;
    let own = partner + 1;
    for cut_offs in 1..=3 {
        let run = stopped(repo, case, at, End::Error, spoiled)?.context("missing run")?;
        assert_eq!((run.ticket.id, run.outcome), (own, Outcome::Interrupted));
        let left = unfinished_beside(repo, partner)?;
        assert_eq!(left.len(), usize::from(cut_offs < 3));
        let is_over = !repo.inspect(own, false)?["outcome"].is_null();
        assert_eq!(is_over, cut_offs == 3);
        let row = oldest(repo)?;
        assert_eq!(
            (row.state == Progress::Taken, row.run),
            (!is_over, Some(own))
        );
        assert_eq!(
            tries_on(repo, case.path)?,
            is_over.then_some(1),
            "lost a bug"
        );
        wake(repo)?;
    }
    Ok(own)
}

pub(super) fn found(case: Sample, finder: Option<&str>) -> Result<Bug> {
    let claim = json!({"title":TITLE,"probe":case.probe});
    Ok(Bug {
        target: Some(case.path.into()),
        runtime: Some(Runtime::Bun),
        claim: Some(serde_json::from_value(claim)?),
        finder: finder.map(str::to_owned),
        ..Bug::default()
    })
}

fn tries_on(repo: &Repo, target: &str) -> Result<Option<u64>> {
    let sql = "SELECT json_quote(tries) FROM line
        WHERE state = 'waiting' AND body ->> '$.target' = ?1";
    let mut found = repo.read(sql, [target])?;
    assert!(found.len() <= 1, "one bug in several rows");
    Ok(found.pop())
}

fn found_twice(case: Sample) -> Result<()> {
    let ways = [
        (GLM, Past::Plain),
        (KIMI, Past::Approved(0)),
        (KIMI, Past::Approved(1)),
        (GLM, Past::FoundAgain),
        (GLM, Past::OtherTest),
    ];
    let cuts = [None, Some(Action::Judge), Some(Action::Review)];
    let cuts: Vec<_> = cuts
        .iter()
        .flat_map(|cut| ways.map(|way| (way, *cut)))
        .collect();
    abreast(&cuts, |&(way, cut)| {
        twice(case, way, cut).with_context(|| format!("{:?}, cut at {cut:?}", way.1))
    })
    .map(drop)
}

fn twice(case: Sample, (first, past): (&str, Past), cut: Option<Action>) -> Result<()> {
    let broken = Sample {
        probe: "no test",
        ..case
    };
    let dir = tempdir()?;
    assert_eq!(case, sample(Runtime::Bun));
    assert!([GLM, KIMI].contains(&first));
    let name = ["finder-a", "finder-b"][usize::from(first == KIMI)];
    let repo = rebase::prepared_copy(dir.path(), name, |root| {
        let repo = init(root, case)?;
        partner(&repo, case)?;
        repo.add_row(&found(broken, Some(first))?.draft())?;
        given_up(&repo, case, Action::Repair, None).map(drop)
    })?;
    let own = repo.last_run()?;
    let mut run = repo.inspect(own, false)?;
    assert_eq!(told(&run["stages"])[1], json!(["hunt", "found"]));
    let mut finders = vec![json!(first), run["stages"][1]["meter"]["model"].clone()];
    assert_eq!(finders[0], finders[1], "somebody else mends the test");
    let judge = &mut run["stages"][3]["meter"]["calls"][0];
    assert_eq!(judge["reason"], "approved");
    match past {
        Past::Plain => {}
        Past::Approved(at) => judge["model"] = finders[at].clone(),
        Past::FoundAgain => {
            let voter = judge["model"].clone();
            finders.push(voter.clone());
            let ended = "UPDATE line SET state = 'done', outcome = 'interrupted' WHERE id = ?1";
            assert_eq!(repo.write(ended, [oldest(&repo)?.id])?, 1);
            let mut other = run.clone();
            (other["run"]["id"], other["fingerprint"]) = (json!(own + 1), "0".repeat(64).into());
            other["stages"][1]["meter"]["model"] = json!(DEEPSEEK);
            finders.push(json!(DEEPSEEK));
            keep(&repo, &other)?;
            repo.add_row(&found(case, voter.as_str())?.draft())?;
        }
        Past::OtherTest => {
            finders[1] = json!(ERGO);
            run["stages"][1]["meter"]["model"] = json!(ERGO);
            run["fingerprint"] = "0".repeat(64).into();
        }
    }
    keep(&repo, &run)?;
    let is_cut = |at| stopped(&repo, case, at, End::Restart, None).is_err();
    let is_cut = cut.map(is_cut);
    let is_asked = matches!(past, Past::Approved(_)) || cut == Some(Action::Review);
    assert!(
        !is_asked || is_cut != Some(false),
        "the judge was not asked"
    );
    if is_cut != Some(false) {
        let run = next_round(&repo, case, "supported")?.0;
        assert_eq!(
            (run.ticket.id, run.outcome),
            (repo.last_run()?, Outcome::Ready)
        );
    }
    let known = finders_until(&repo, repo.last_run()?)?;
    let finders = finders.iter().filter_map(Value::as_str);
    for finder in finders.map(symbiote_core::model_family) {
        assert!(known.contains(finder), "{finder} left the records");
    }
    let votes = apart(&repo, repo.last_run()?)?;
    assert!(votes >= 3, "{votes} votes");
    assert_eq!(refusal(&repo)?, None);
    Ok(())
}

fn finders_until(repo: &Repo, run: u64) -> Result<BTreeSet<String>> {
    let sql = "SELECT json_quote(body ->> '$.finder') FROM line
        WHERE kind = 'bug' AND body ->> '$.finder' IS NOT NULL
        UNION SELECT json_quote(record ->> '$.meter.model') FROM stage
        WHERE run <= ?1 AND record ->> '$.action' = 'hunt' AND record ->> '$.result' = 'found'";
    let found = repo.read::<String>(sql, [run])?;
    let families = found.iter().map(|model| symbiote_core::model_family(model));
    Ok(families.map(str::to_owned).collect())
}

pub(super) fn apart(repo: &Repo, run: u64) -> Result<usize> {
    let mut finders = finders_until(repo, run - 1)?;
    let family = |model: &Value| {
        let model = model.as_str().context("a vote without a model")?;
        anyhow::Ok(symbiote_core::model_family(model).to_owned())
    };
    let handed_on = "SELECT json(iif(run.record ->> '$.delivery.note' IS NULL,
            json_quote(stage.record ->> '$.meter.model'), 'null'))
        FROM run JOIN stage ON stage.run = run.id
        WHERE run.id < ?1 AND run.record -> '$.delivery' IS NOT NULL
            AND stage.record ->> '$.action' = 'repair' AND stage.record ->> '$.result' = 'proposed'
        ORDER BY run.id DESC, nr DESC LIMIT 1";
    let handed_on = repo
        .read::<Option<String>>(handed_on, [run])?
        .pop()
        .flatten();
    let mut writers = BTreeSet::new();
    if let Some(model) = handed_on {
        writers.insert(family(&json!(model))?);
    }
    let mut judges = BTreeSet::new();
    let stages = "SELECT json_array(run = ?1, json(record)) FROM stage
        WHERE run <= ?1 ORDER BY run, nr";
    let mut votes = 0;
    for (is_now, stage) in repo.read::<(u64, Value)>(stages, [run])? {
        if is_now == 0 {
            let calls = rows_of(&stage["meter"]["calls"]).filter(|_| stage["action"] == "judge");
            for call in calls {
                judges.insert(family(&call["model"])?);
            }
            continue;
        }
        let (seat, model) = (&stage["action"], &stage["meter"]["model"]);
        match seat.as_str() {
            Some("hunt") if stage["result"] == "found" => drop(finders.insert(family(model)?)),
            Some("repair") if stage["result"] == "proposed" => {
                writers.insert(family(model)?);
            }
            Some("judge" | "review") => {
                let mut free: Option<String> = None;
                for call in rows_of(&stage["meter"]["calls"]) {
                    let voter = family(&call["model"])?;
                    let is_first = seat == "judge" && judges.contains(&voter);
                    let is_writer = writers.contains(&voter) && !is_first;
                    assert!(!is_writer, "writer {voter} voted");
                    let is_kin = finders.contains(&voter);
                    ensure!(
                        !is_kin
                            || seat == "review"
                                && *free.get_or_insert_with(|| voter.clone()) == voter,
                        "run {run}, {seat}: {voter} voted {}; found by {finders:?}, \
                         written by {writers:?}",
                        call["reason"]
                    );
                    votes += 1;
                }
            }
            _ => {}
        }
    }
    Ok(votes)
}

fn rows_of(all: &Value) -> impl Iterator<Item = &Value> {
    all.as_array().into_iter().flatten()
}

fn refusal(repo: &Repo) -> Result<Option<String>> {
    assert_eq!(
        repo.write("DELETE FROM line WHERE kind = 'approval'", [])?,
        1
    );
    let refusal = repo.review(repo.last_run()?).err();
    Ok(refusal.map(|error| error.root_cause().to_string()))
}

struct ManyReads;

impl Workers for ManyReads {
    fn execute(&mut self, step: &Step, _: &Plan, _: &Snapshot, sheet: &mut Sheet) -> Result<Reply> {
        assert!(matches!(step, Step::Repair(_)));
        sheet.meter.model = Some(ERGO.into());
        for nr in 0..120 {
            let paths = (0..90).map(|id| format!("src/{}/{id:0100}", nr / 2));
            sheet.meter.calls.push(symbiote_engine::Meter {
                model: Some(ERGO.into()),
                input_tokens: Some(100),
                output_tokens: Some(10),
                estimated_nano_usd: Some(1000),
                reads: paths.collect(),
                ..Default::default()
            });
        }
        Ok(Reply::Repair(None))
    }
}

fn saved_drafts(case: Sample) -> Result<()> {
    for (harm, failed, left) in [
        (Severity::Medium, 0, 3),
        (Severity::Critical, 0, 5),
        (Severity::Critical, 4, 1),
        (Severity::Low, 2, 0),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let own = younger_partner(&repo, case)? + 1;
        let mut bug = found(case, None)?;
        bug.claim.as_mut().context("missing claim")?.severity = Some(harm);
        let id = repo.add_row(&bug.draft())?;
        stopped(&repo, case, Action::Repair, End::Error, None)?;
        let mut next = saved_step(&repo, own)?;
        assert_eq!(repo.above(id)?[0].bug()?.harm, None);
        assert_eq!(
            next["attempts"]["approved_proof"]["claim"]["severity"],
            json!(harm)
        );
        next["attempts"]["retries"]["repairs"] = json!(failed);
        let resume = "UPDATE line SET body = ?1, after_ms = 0
            WHERE kind = 'proof' AND run = ?2";
        assert_eq!(repo.write(resume, (next.to_string(), own))?, 1);
        let result = intent::controller(&repo, &mut |_| {}).round(&mut ManyReads)?;
        let result = result.context("no round")?;
        assert_eq!((result.ticket.id, result.outcome), (own, Outcome::NoRepair));
        let run = repo.inspect(own, false)?;
        assert!(run.to_string().len() < 1024 * 1024);
        let drafts = rows_of(&run["stages"]).filter(|s| s["action"] == "repair");
        let mut paid = 0;
        for draft in drafts {
            let calls: Vec<_> = rows_of(&draft["meter"]["calls"]).collect();
            let reads: Vec<_> = calls.iter().flat_map(|c| rows_of(&c["reads"])).collect();
            let once: BTreeSet<_> = reads.iter().map(|path| path.to_string()).collect();
            assert!(reads.len() > 90, "lost the files it read");
            assert_eq!(once.len(), reads.len(), "listed a file twice");
            paid += calls.len();
        }
        assert_eq!(paid, 120 * left);
    }
    Ok(())
}

fn costly_bug(case: Sample) -> Result<()> {
    let wrong = Sample {
        after: "Math.max.bind(null, 50)",
        ..case
    };
    let share = 300_000_000;
    let limit = symbiote_core::bug::NANO_USD_MAX - share;
    let charge = |meter: &mut Value, nano_usd: u64| {
        (meter["input_tokens"], meter["output_tokens"]) = (json!(1), json!(1));
        meter["estimated_nano_usd"] = json!(nano_usd);
    };
    let lives = [
        (0, Action::Prove, 3, Outcome::NoRepair),
        (limit - 1, Action::Prove, 1, Outcome::Regression),
        (limit, Action::Hunt, 3, Outcome::NoRepair),
    ];
    abreast(&lives, |&(spent, first, repairs, end)| {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        partner(&repo, case)?;
        repo.add_row(&found(case, None)?.draft())?;
        let own = given_up(&repo, case, Action::Repair, None)?;
        let mut run = repo.inspect(own, false)?;
        let known = oldest(&repo)?.id;
        let probe = "another test";
        let other = repo.add_row(&found(Sample { probe, ..case }, None)?.draft())?;
        assert!(repo.hunt_shares(&[])?.is_empty());
        assert!(repo.hunt_shares(&[known, other])?.is_empty());
        let hunted = "UPDATE line SET body = json_set(body, '$.hunt', ?2),
            state = iif(id = ?1, 'done', state), outcome = iif(id = ?1, 'no_finding', outcome)
            WHERE kind = 'bug' AND id IN (?1, ?3)";
        assert_eq!(repo.write(hunted, (other, own + 2, known))?, 2);
        for (id, bug, bill) in [
            (own + 1, Some(99), limit),
            (own + 2, None, 2 * share),
            (own, Some(known), spent),
        ] {
            (run["run"]["id"], run["run"]["bug"]) = (json!(id), json!(bug));
            run["prior_attempts"] = json!([run["stages"][0]]);
            charge(&mut run["stages"][1]["meter"]["calls"][0], bill / 2);
            charge(&mut run["prior_attempts"][0]["meter"], bill - bill / 2);
            keep(&repo, &run)?;
        }
        assert_eq!(
            [known, other].map(|bug| repo.hunt_share(bug).ok()),
            [Some(share); 2]
        );
        let asked = [other, known, other, 99];
        let shares = repo.hunt_shares(&asked)?;
        assert_eq!(shares, [(known, share), (other, share)].into());
        assert_eq!(repo.hunt_shares(&[known])?, [(known, share)].into());
        repo.feedback(own, Feedback::Useful)?;
        let (run, actions) = next_round(&repo, wrong, "supported")?;
        assert_eq!(run.outcome, end, "{spent} spent");
        assert_eq!(actions.first(), Some(&first), "{spent} spent");
        let steps = told(&repo.inspect(run.ticket.id, false)?["stages"]).to_string();
        let tries = steps.matches(r#"["repair","#).count();
        assert_eq!(tries, repairs, "{spent} spent: {steps}");
        Ok(())
    })
    .map(drop)
}

fn outgrown_probe(case: Sample) -> Result<()> {
    let wrong = Sample {
        after: "Math.max.bind(null, 50)",
        ..case
    };
    let first = Sample {
        probe: r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("limit", () => expect(clampToMaximum(12, 9)).toBe(9))
test("control", () => expect(clampToMaximum(0, 0)).toBe(0))"#,
        ..wrong
    };
    let lives = [
        (wrong, "supported", (Outcome::NoRepair, Action::Repair)),
        (case, "wrong_behavior", (Outcome::Refuted, Action::Judge)),
    ];
    abreast(&lives, |&(next, verdict, expected)| {
        let dir = tempdir()?;
        let repo = init(dir.path(), first)?;
        partner(&repo, first)?;
        repo.add_row(&found(first, None)?.draft())?;
        let run = stopped(&repo, first, Action::Land, End::Error, None)?;
        let run = run.context("missing run")?;
        assert_eq!(run.outcome, Outcome::NoRepair);
        let source = case.source.replace("limit)\n", "limit) || 1\n");
        fs::write(dir.path().join(case.path), source)?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "zero"])?;
        let run = stopped(&repo, case, Action::Hunt, End::Error, None)?;
        let run = run.context("missing run")?;
        assert_eq!(run.outcome, Outcome::Interrupted);
        let own = run.ticket.id;
        let left: Vec<_> = repo.unfinished()?.iter().map(|run| run.id).collect();
        assert_eq!(left, [own], "gave up a known bug");
        partner_again(&repo, case, own)?;
        let asked = repo.add_row(&Draft {
            parent: None,
            words: "Zero is a limit too.".into(),
            body: Body::rule(None, Severity::High, vec![]),
            added_by: AGENT.into(),
            run: None,
        })?;
        let (end, calls) = intent::round(
            &repo,
            |_, _, _| json!({"files":[],"how":"No other file sets the limit."}),
        )?;
        assert_eq!(calls[0].0, "find", "the requested search waited");
        assert_eq!(end, Outcome::NoFinding);
        assert_eq!(repo.above(asked)?[0].outcome, Some(end));
        let (run, actions) = next_round(&repo, next, verdict)?;
        assert_eq!((run.ticket.id, run.outcome), (own, expected.0));
        assert_eq!(actions.first(), Some(&Action::Hunt));
        assert_eq!(actions.last(), Some(&expected.1));
        if expected.0 == Outcome::NoRepair {
            partner_again(&repo, case, own)?;
            assert_eq!(finish(&repo, case, "")?.0, Outcome::Ready);
        }
        Ok(())
    })
    .map(drop)
}

fn spoiled_panel(case: Sample) -> Result<()> {
    let missing = Some("panel incomplete");
    let related = Some("panel lacked family independence");
    let lives = [
        (Action::Repair, Action::Judge, None, None),
        (Action::Land, Action::Repair, Some(GLM), related),
        (Action::Land, Action::Judge, None, missing),
        (Action::Land, Action::Review, None, missing),
        (Action::Land, Action::Review, Some(ERGO), related),
        (Action::Land, Action::Judge, Some(KIMI), related),
        (Action::Land, Action::Review, Some(KIMI), None),
        (Action::Land, Action::Review, Some(AGENT), missing),
    ];
    abreast(&lives, |&(at, action, voter, expected)| {
        let spoiled = Some((action, voter));
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        partner(&repo, case)?;
        repo.add_row(&found(case, Some(KIMI))?.draft())?;
        if at == Action::Repair {
            given_up(&repo, case, at, spoiled)?;
            assert_eq!(finish(&repo, case, "supported")?.0, Outcome::Ready);
        } else {
            let run = stopped(&repo, case, at, End::Error, spoiled)?;
            assert!(run.is_some_and(|run| run.outcome == Outcome::Ready));
        }
        assert_eq!(refusal(&repo)?.as_deref(), expected, "{spoiled:?}");
        Ok(())
    })
    .map(drop)
}

fn stopped(
    repo: &Repo,
    case: Sample,
    at: Action,
    end: End,
    spoiled: Option<Spoiled>,
) -> Result<Option<symbiote_engine::Record>> {
    STOP.set(false);
    crate::delivery::preflight(repo)?;
    Controller {
        repo,
        options: Options {
            stop: &|| STOP.get(),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(&mut Interrupt {
        inner: Team {
            model: AnyStage(case, "supported"),
            sandbox: Disposable::new(case)?,
        },
        repo,
        end,
        at,
        spoiled,
    })
}

fn finish(repo: &Repo, case: Sample, verdict: &'static str) -> Result<(Outcome, Action)> {
    let (run, actions) = next_round(repo, case, verdict)?;
    assert_eq!(actions.first(), Some(&Action::Prove));
    let is_refused = verdict == "invalid_probe" && actions.contains(&Action::Judge);
    assert_eq!(actions.contains(&Action::Hunt), is_refused, "{actions:?}");
    let is_open = tries_on(repo, case.path)?.is_some();
    let is_due = run.outcome == Outcome::NoRepair;
    assert_eq!(is_open, is_due, "known bug never settles");
    Ok((run.outcome, *actions.last().context("no stage ran")?))
}

pub(super) fn next_round(
    repo: &Repo,
    case: Sample,
    verdict: &'static str,
) -> Result<(symbiote_engine::Record, Vec<Action>)> {
    round_of(repo, case, verdict, 99)
}

pub(super) fn paired_round(repo: &Repo, case: Sample) -> Result<(Record, Vec<Action>)> {
    round_with(repo, case, "supported", 99, pair::join)
}

fn round_of(
    repo: &Repo,
    case: Sample,
    verdict: &'static str,
    hunts_per_day: u32,
) -> Result<(symbiote_engine::Record, Vec<Action>)> {
    round_with(repo, case, verdict, hunts_per_day, |_, _| Ok(()))
}

fn round_with(
    repo: &Repo,
    case: Sample,
    verdict: &'static str,
    hunts_per_day: u32,
    join: fn(&Repo, &Held) -> Result<()>,
) -> Result<(Record, Vec<Action>)> {
    let mut actions = Vec::new();
    let mut team = Team {
        model: AnyStage(case, verdict),
        sandbox: Disposable::new(case)?,
    };
    crate::delivery::preflight(repo)?;
    let run = Controller {
        repo,
        options: hunting(hunts_per_day),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .continue_round(&mut team, (0, Held::new()), |_, _, held| join(repo, held))?
    .context("missing next run")?;
    Ok((run, actions))
}

struct Interrupt<'a> {
    inner: Team<AnyStage, Disposable>,
    repo: &'a Repo,
    end: End,
    at: Action,
    spoiled: Option<Spoiled>,
}

impl Workers for Interrupt<'_> {
    fn models(&self) -> &'static [&'static str] {
        self.inner.models()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        let is_cut = step.action() == Some(self.at);
        STOP.set(is_cut && self.end == End::Stop);
        if !is_cut || self.end == End::Stop {
            let reply = self.inner.execute(step, plan, snapshot, sheet);
            let spoiled = self.spoiled.filter(|(of, _)| step.action() == Some(*of));
            let is_by_hand = self.spoiled == Some((Action::Review, Some(AGENT)));
            if self.spoiled == Some((Action::Repair, Some(GLM))) {
                if matches!(step, Step::Repair(_)) {
                    let mut first = sheet.meter.calls[0].clone();
                    first.model = Some(GLM.into());
                    sheet.meter.calls.insert(0, first);
                } else if matches!(step, Step::Review(_)) {
                    assert!(sheet.writers.iter().any(|id| id == GLM));
                    let votes = &sheet.meter.calls;
                    let independent = |vote: &symbiote_engine::Meter| {
                        vote.model.as_deref().map(symbiote_core::model_family)
                            != Some(symbiote_core::model_family(GLM))
                    };
                    assert!(votes.iter().all(independent));
                    let mut vote = votes.last().context("missing vote")?.clone();
                    vote.model = Some(symbiote_providers::catalog::GLM_FLASH.into());
                    sheet.meter.calls.push(vote);
                }
            } else if is_by_hand && matches!(step, Step::Repair(_) | Step::Review(_)) {
                sheet.meter.calls.clear();
                sheet.meter.model = Some(AGENT.into());
            } else if let Some(((_, voter), vote)) = spoiled.zip(sheet.meter.calls.last_mut()) {
                match voter {
                    Some(model) => vote.model = Some(model.into()),
                    None => vote.reason = Some("rejected".into()),
                }
            }
            return reply;
        }
        if self.end == End::Restart {
            assert_eq!(self.repo.recover_workers()?.len(), 1);
        }
        bail!("interrupted")
    }
}

pub(super) struct AnyStage(pub(super) Sample, pub(super) &'static str);
impl Model for AnyStage {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage = q["messages"].to_string();
            let payload = merge_payload(&q)?;
            if stage.contains("Fix the single proven bug at its root cause")
                || payload["evidence"]["bugs"].is_array()
            {
                let usage = json!({"input_tokens":10,"output_tokens":5});
                let answer = pair::answer(&payload, self.0.fix());
                return Ok(metered_response(answer, usage));
            }
            Ok(response(if stage.contains("SKEPTICAL REFUTATION") {
                assert_ne!(self.1, "", "approved bug judged again");
                json!({"approve":self.1 == "supported","reason":self.1})
            } else if stage.contains("RAW PROPOSED") || merge_payload(&q)?["landed"].is_string() {
                let reason = Some(self.1).filter(|v| !matches!(*v, "" | "supported"));
                let why = reason.unwrap_or("supported");
                let vote = json!({"approve":reason.is_none(),"reason":why});
                pair::answer(&payload, vote)
            } else {
                let probe = self.0.probe;
                json!({"finding":{"title":"upper bound","probe":probe,"breaks_invariant":true}})
            }))
        })
    }
}

pub(super) fn search_dynamic_proven_replay() -> Result<()> {
    let case = Sample {
        source: "import { helperClamp } from './helper'\n\
            export const clampToMaximum = (n: number, limit: number) => \
            helperClamp(n, limit)\n",
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("helper.ts"),
        "export const helperClamp = (n: number, limit: number) => Math.max(n, limit)\n",
    )?;
    repo.git(&["add", "helper.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "helper"])?;
    fs::write(
        dir.path().join("range.ts"),
        "import { helperClamp } from './helper'\n\
            export const clampToMaximum = (n: number, limit: number) => \
            {\n    return helperClamp(n, limit)\n}\n",
    )?;
    repo.git(&["add", "range.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "target"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":6}"#)?;
    repo.policy(Some(&policy))?;
    let partner = partner(&repo, case)?;
    let mut team1 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: true,
            writer: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let failed = ctl.round(&mut team1)?.context("missing proven-fail run")?;
    assert_eq!(failed.outcome, Outcome::Regression);
    ctl.options.turn = Some(symbiote_core::Stage::Fix);
    let other = ctl
        .round(&mut team1)?
        .context("missing partner verification")?;
    assert_eq!(other.ticket.id, partner);
    assert_eq!(other.outcome, Outcome::Regression);
    let known = open_bugs(&repo, true)?;
    let runs: Vec<_> = known.iter().map(|row| row.run).collect();
    let expected = [Some(partner), Some(failed.ticket.id)];
    assert_eq!(runs, expected, "proven bug not retained");
    resume(&repo, case)
}

fn resume(repo: &Repo, case: Sample) -> Result<()> {
    let mut actions = Vec::new();
    let mut team2 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: false,
            writer: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let resumed = Controller {
        repo,
        options: options(),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team2)?
    .context("missing resumed run")?;
    assert_eq!(resumed.outcome, Outcome::Ready, "{actions:?}");
    assert!(!actions.contains(&Action::Hunt));
    assert!(
        open_bugs(repo, true)?.is_empty(),
        "proven resume failed: {:?} {:?}",
        resumed.outcome,
        actions
    );
    let review = repo.review(resumed.ticket.id)?;
    let files = review["files"].as_array().context("missing review files")?;
    assert!(files.iter().any(|f| f == "helper.ts"));
    assert!(
        !files.iter().any(|f| f == "range.ts"),
        "expected dynamic helper-only edit without slot 0 mutation: {files:?}"
    );

    Ok(())
}
struct DynamicModel {
    turn: usize,
    probe: String,
    fail_first_round: bool,
    writer: String,
}
impl Model for DynamicModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let messages = q["messages"].as_array().context("missing messages")?;
            let payload = merge_payload(&q)?;
            let turn = self.turn;
            self.turn += 1;
            let answer = if self.fail_first_round {
                self.failed_search(messages, turn)?
            } else {
                match turn {
                    2 | 3 => {
                        assert_eq!(payload["passed"], payload["checks"]);
                        assert!(payload["passed"].is_array());
                        json!({"approve":true,"reason":"supported"})
                    }
                    0 => {
                        assert!(payload["passed"].is_null());
                        let open = &payload["guidance"]["open_findings"];
                        assert!(open.is_null(), "a writer hears of open bugs: {open}");
                        let earlier = &payload["correction"]["earlier_failures"];
                        assert_eq!(earlier.as_array().map(Vec::len), Some(2), "{earlier}");
                        let trial = earlier[1].to_string();
                        assert!(
                            trial.contains("Expected"),
                            "lost why the trial failed: {trial}"
                        );
                        let bug = &payload["evidence"]["bugs"][0];
                        assert_eq!(bug["judge_reasons"], json!(["mechanism holds"]));
                        self.writer = q["model"].as_str().context("no writer")?.to_owned();
                        edits(&[["helper.ts", "Math.max", "Math.max.bind(null, 50)"]])
                    }
                    1 => {
                        repairs::corrected(
                            &q,
                            &self.writer,
                            "Math.max.bind(null, 50)",
                            "\"probe_output\":",
                        )?;
                        edits(&[["helper.ts", "Math.max", "Math.min"]])
                    }
                    _ => bail!("unexpected resume-round turn {turn}"),
                }
            };
            Ok(response(pair::answer(&payload, answer)))
        })
    }
}

impl DynamicModel {
    fn failed_search(&self, messages: &[Value], turn: usize) -> Result<Value> {
        Ok(match turn {
            0 => json!({"command":"grep -rn Math.max ."}),
            1 => {
                let hits = messages[4]["content"]
                    .as_str()
                    .context("missing search response")?;
                assert!(hits.contains("helper.ts"));
                assert!(hits.contains("Math.max"), "search missed helper.ts: {hits}");
                json!({"command":"grep -rn nowhere ."})
            }
            2 => {
                assert_eq!(messages[6]["content"], "exit 1\n", "hid how it ended");
                json!({"finding":{"title":"helper uses max","probe":self.probe}})
            }
            3 => json!({"approve":true,"reason":"supported","summary":"mechanism holds"}),
            4..=17 => edits(&[["missing.ts", "x", "y"]]),
            18 => edits(&[["helper.ts", "Math.max", "Math.max.bind(null, 50)"]]),
            _ => bail!("unexpected fail-round turn {turn}"),
        })
    }
}
