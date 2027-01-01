use super::*;
use crate::fuse::{self, Cut, SAVES_MAX};
use std::collections::BTreeMap;
use std::path::PathBuf;
use symbiote_core::accept::Gate;

mod alone;
mod apart;
mod approved;
pub(super) mod charges;
pub(super) mod crash;
mod entered;
mod freed;
pub(super) mod gates;
mod independent;
pub(super) mod interrupted;
mod lost;
mod once;
mod patient;
pub(super) mod project;
mod queued;
mod redone;
mod reopened;
mod shared;
mod split;
pub(super) mod stacked;
mod tested;
mod twisted;
mod unlocked;

pub(super) const SETTLE_STEPS_MAX: usize = 16;
const RECHECKS_MAX: usize = 3;
const MERGE_ANSWER: u32 = 5;
const LOG: u32 = 6;
const SILENCE: u32 = 7;
const OUTAGE: u32 = 8;
const ANY_TIME: u64 = u64::MAX >> 1;
const REFUSAL: &str = "unit:\n(fail) short lines\nat /ci/work/unrelated.test.ts:4:1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change {
    Disjoint,
    CatalogShift,
    Overlap,
    RejectedReview,
    RedMain,
    Clash,
    AlreadyFixed,
    Conflict,
    Moot,
    Withheld,
    Untested,
}

pub(super) const SCENES: [Scene; 31] = [
    ("cut off at every save", crash::replay),
    ("approved fixes", || approved::replay(bun())),
    ("file freed by a merge", || freed::replay(bun())),
    ("fix alone", || alone::replay(bun())),
    ("merged once", || once::replay(bun())),
    ("gates", || gates::replay(bun())),
    ("moved gate failures", || gates::moved_failures(bun())),
    ("re-check cut off", || interrupted::replay(bun())),
    ("independent change", || independent::replay(bun())),
    ("twisted change", || twisted::replay(bun())),
    ("patient host", || patient::replay(bun())),
    ("moved base", || {
        parts(&[
            saved_python_test,
            || measured_rechecks(bun()),
            || moved_approval(bun(), false),
            || moved_approval(bun(), true),
            || reopened::split_red_main(bun(), true, true),
            || reopened::split_red_main(bun(), true, false),
            || reopened::split_red_main(bun(), false, true),
            || moved_base(bun()),
        ])
    }),
    ("own test after a move", || tested::replay(bun())),
    ("rechecks side by side", || tested::side_by_side(bun())),
    ("retried rechecks last", || tested::retries_last(bun())),
    ("own test after a move and a policy change", tested::unkept),
    ("own test after a move and three cutoffs", tested::cut_off),
    (
        "own test after a move with unreadable paths",
        tested::unreadable,
    ),
    ("refused fix", project::replay),
    ("refused fix after a move", || refused(bun(), true)),
    ("fix checked apart", || apart::replay(bun())),
    ("lost check", || lost::replay(bun())),
    ("queued fixes", || queued::replay(bun())),
    ("shared check", || {
        for name in [None, Some("other2.ts"), Some("other2 clamp")] {
            shared::dozen(bun(), name)?;
        }
        shared::replay(bun())
    }),
    ("severity in a shared check", || shared::severity(bun())),
    ("shared check behind", || shared::every_save(bun(), true)),
    ("shared check on a real server", stacked::replay),
    ("shared check taken apart", || split::replay(bun())),
    ("redone fix", || redone::replay(bun())),
    ("unlocked delivery", || unlocked::replay(bun())),
    ("entered charges", || entered::replay(bun())),
];

pub(crate) fn duplicate(source: &Path, root: &Path) -> Result<Repo> {
    assert!(root.is_absolute());
    assert!(fs::read_dir(root)?.next().is_none());
    let destination = root.to_str().context("fixture path")?;
    copies::own(source, &["cp", "-R", ".", destination])?;
    Repo::open(root)
}

fn prepared(
    root: &Path,
    name: &str,
    build: impl FnOnce(&Path) -> Result<Vec<u64>>,
) -> Result<(Repo, Vec<u64>)> {
    let repo = prepared_copy(root, name, |dir| {
        let ids = build(dir)?;
        assert!(!ids.is_empty());
        assert_eq!(fixes(&Repo::open(dir)?, false)?, ids);
        Ok(())
    })?;
    let ids = fixes(&repo, false)?;
    Ok((repo, ids))
}

pub(super) fn prepared_copy(
    root: &Path,
    name: &str,
    build: impl FnOnce(&Path) -> Result<()>,
) -> Result<Repo> {
    let place = copies::PROPOSALS.project(name);
    fs::create_dir_all(&place)?;
    let turn = fs::File::create(place.join("lock"))?;
    turn.lock()?;
    let source = place.join("ready");
    if !source.try_exists()? {
        let draft = tempfile::tempdir_in(&place)?;
        build(draft.path())?;
        fs::rename(draft.path(), &source)?;
    }
    drop(turn);
    let repo = duplicate(&source, root)?;
    assert_ne!(repo.root, source);
    Ok(repo)
}

fn proposed(root: &Path, case: Sample, mode: Change) -> Result<(Repo, u64)> {
    assert_eq!(case, bun());
    let name = match mode {
        Change::Disjoint => "counted",
        Change::CatalogShift => "catalog",
        _ => "ordinary",
    };
    let (repo, ids) = prepared(root, name, |dir| {
        let repo = init(dir, case)?;
        Ok(vec![proposal(&repo, case, mode)?.ticket.id])
    })?;
    assert_eq!(ids.len(), 1);
    Ok((repo, ids[0]))
}

fn bun() -> Sample {
    sample(Runtime::Bun)
}

const MOVES: [Change; 10] = [
    Change::Disjoint,
    Change::CatalogShift,
    Change::Overlap,
    Change::RejectedReview,
    Change::RedMain,
    Change::AlreadyFixed,
    Change::Conflict,
    Change::Moot,
    Change::Withheld,
    Change::Untested,
];

fn saved_python_test() -> Result<()> {
    let dir = tempdir()?;
    let case = Sample {
        manifest: "pytest.py",
        metadata: "from pathlib import Path
if Path('test_clamp.py').is_file():
    from sys import argv
    from test_clamp import test_limit, test_negative_balance
    tests = [test_limit, test_negative_balance]
    if '-k' in argv:
        tests = [test for test in tests if test.__name__ == argv[argv.index('-k') + 1]]
    for test in tests:
        test()
    print(len(tests), 'passed')
",
        ..sample(Runtime::Python)
    };
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, "pytest.ini", Some("[pytest]\n"))?;
    hardening::switch_on(&repo)?;
    crate::delivery::preflight(&repo)?;
    let test = "from clamp import clamp\n\ndef test_limit(): assert clamp(12, 9) == 9, 'limit'\n";
    let mut fix = edits(&[
        [case.path, case.before, case.after],
        ["test_clamp.py", "", test],
    ]);
    fix["test"] = json!("test_limit");
    fix["invariant"] = json!("The lower number wins.");
    pair::waiting(&repo, case)?;
    let run = redone::round(&repo, case, fix, false)?;
    assert_eq!(run.outcome, Outcome::Ready);
    let config = "[pytest]\npython_files = spec_*.py\n";
    intent::commit(&repo, "pytest.ini", Some(config))?;
    let mut host = MemHost::at(repo.base()?.head);
    let id = run.ticket.id;
    assert_eq!(
        repo.accept(id, || Ok(&mut host))?["pending"]["base"],
        host.main
    );
    repo.accept(id, || Ok(&mut host))?;
    assert!(host.branch.is_some());
    Ok(())
}

pub(super) fn require_review(repo: &Repo, id: u64) -> Result<()> {
    let split = "UPDATE line SET body = json_set(body, '$.split', json('true'))
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(split, [id])?, 1);
    Ok(())
}

fn measured_rechecks(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    repo.accept(id, || Ok(&mut host))?;
    require_review(&repo, id)?;
    repo.accept(id, || Ok(&mut host))?;
    let mut emit = |_| {};
    let mut control = intent::controller(&repo, &mut emit);
    for expected in 1..=3 {
        let check = expected < 3;
        let wrong = [(Some(!check), check), (Some(false), false)];
        for (checks, can_ask) in wrong {
            let copy = tempdir()?;
            let other = duplicate(dir.path(), copy.path())?;
            let mut quiet = |_| {};
            let mut denied = intent::controller(&other, &mut quiet);
            denied.options.checks = checks;
            denied.options.can_ask = can_ask;
            let picked = denied.pick(&mut Held::new(), probe.models())?;
            assert!(
                picked.is_none_or(|task| task.run != id),
                "wrong pool {expected}"
            );
        }
        control.options.checks = Some(check);
        control.options.can_ask = !check;
        let task = control.pick(&mut Held::new(), probe.models())?;
        let task = task.context("missing recheck")?;
        assert_eq!(task.run, id);
        let done = control.work(task, &mut probe)?;
        assert_eq!(
            done.break_value().map(|run| run.outcome),
            Some(Outcome::Ready)
        );
        assert_eq!(probe.dispatches, expected);
    }
    let sql = "SELECT json_array(pool, units) FROM spell WHERE slot = 6 ORDER BY rowid";
    assert_eq!(repo.read::<[u64; 2]>(sql, [])?, [[1, 0], [1, 0], [0, 0]]);
    assert_eq!(probe.verify_calls, 1);
    Ok(())
}

fn moved_approval(case: Sample, restart: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        repo.accept(id, || Ok(&mut host))?;
    }
    for _ in 0..2 {
        let fix = repo.take_recheck(ANY_TIME, false, &|_| false);
        fix.context("missing proof or verification")?
            .run(&repo, &mut probe)??;
    }
    assert_eq!(host.merges, 0);
    let repo = if restart {
        let repo = Repo::open(dir.path())?;
        assert!(repo.recover_workers()?.is_empty());
        repo
    } else {
        repo
    };
    assert!(!repo.is_recheck_due(ANY_TIME), "another review");
    assert_eq!(follow(&repo, id, &mut host, &mut probe)?.0, "landed");
    assert_eq!(
        (probe.dispatches, probe.verify_calls, host.merges),
        (2, 1, 1)
    );
    check_merge_seen(&repo, &[id], false)?;
    assert!(review_again(&repo)?.is_empty());
    Ok(())
}

fn check_moved_telemetry(repo: &Repo, id: u64, mode: Change, refused: bool) -> Result<()> {
    assert!(id > 0);
    if mode == Change::RejectedReview {
        check_merge_seen(repo, &[], false)?;
        let causes = review_again(repo)?;
        assert_eq!(causes.len(), 1);
        assert_eq!(causes[0].0, id);
        let why = &causes[0].2;
        assert_eq!(why["split"], true);
        assert_eq!(why["truncated"], false);
        assert!(why["lead"].is_null());
        assert_eq!(why["members"], json!([]));
        return Ok(());
    }
    if refused {
        check_merge_seen(repo, &[], false)?;
        return Ok(());
    }
    check_merge_seen(repo, &[id], false)?;
    assert!(review_again(repo)?.is_empty());
    let sql = "SELECT json_array(b.added_ms, m.at_ms, r.record -> '$.finished_ms')
        FROM run r
        JOIN line b ON b.id = r.record ->> '$.run.bug'
        JOIN merge_seen m ON m.run = r.id
        WHERE r.id = ?1";
    let times = repo.read::<[u64; 3]>(sql, [id])?;
    let [[added, at, finished]] = times.as_slice() else {
        bail!("missing merge_seen timing for {id}: {times:?}");
    };
    assert!(*added <= *at);
    assert!(*at <= *finished);
    Ok(())
}

pub(in crate::fixture) fn merge_seen(repo: &Repo) -> Result<Vec<(u64, u64)>> {
    let sql = "SELECT json_array(run, at_ms) FROM merge_seen ORDER BY run";
    let rows = repo.read::<(u64, u64)>(sql, [])?;
    assert!(rows.iter().all(|(run, _)| *run > 0));
    assert!(rows.iter().all(|(_, at)| *at > 0));
    Ok(rows)
}

pub(in crate::fixture) fn review_again(repo: &Repo) -> Result<Vec<(u64, u64, Value)>> {
    let sql = "SELECT json_array(run, at_ms, json(why)) FROM review_again ORDER BY run, at_ms";
    let rows = repo.read::<(u64, u64, Value)>(sql, [])?;
    assert!(rows.iter().all(|(run, at, _)| *run > 0 && *at > 0));
    assert!(rows.iter().all(|(_, _, why)| why.is_object()));
    Ok(rows)
}

pub(in crate::fixture) fn check_merge_seen(
    repo: &Repo,
    ids: &[u64],
    same_time: bool,
) -> Result<()> {
    assert!(!same_time || !ids.is_empty());
    let rows = merge_seen(repo)?;
    let mut expected = ids.to_vec();
    expected.sort_unstable();
    let found: Vec<u64> = rows.iter().map(|(run, _)| *run).collect();
    assert_eq!(found, expected, "merge_seen rows: {rows:?}");
    if same_time {
        let at = rows[0].1;
        assert!(rows.iter().all(|(_, seen)| *seen == at), "{rows:?}");
    }
    Ok(())
}

fn moved_base(case: Sample) -> Result<()> {
    abreast(&MOVES, |&mode| {
        let dir = tempdir()?;
        let (repo, id) = proposed(dir.path(), case, mode)?;
        let original = repo.inspect(id, false)?;
        advance(&repo, case, mode)?;
        if mode == Change::RedMain {
            return reopened::red_main(&repo, id, case);
        }
        let moved_head = repo.base()?.head;
        let mut host = MemHost::at(moved_head.clone());
        let mut rebaser = RebaseProbe::new(case, mode.verdict())?;
        let first = deliver(&repo, id, &mut host, &mut rebaser)?;
        let is_moot = matches!(mode, Change::AlreadyFixed | Change::Conflict);
        if is_moot || mode.rule().is_some() {
            assert!(first["outcome"] == "stale");
            assert!(host.merges == 0, "{mode:?} should close stale: {first}");
            reopened::check_reopened(&repo, id)?;
            if mode == Change::Conflict {
                reopened::displaced(&repo, case, id)?;
            }
            return Ok(());
        }
        assert_eq!(first["pending"]["base"], moved_head, "{mode:?}: {first}");
        assert_eq!(first["pending"]["phase"], "preparing");
        if mode == Change::RejectedReview {
            require_review(&repo, id)?;
        }
        deliver(&repo, id, &mut host, &mut rebaser)?;
        assert!(host.branch.is_some());
        assert_eq!(rebaser.dispatches, 0, "checked again before the push");
        if mode == Change::Disjoint {
            due_before_merge(&repo, id, &mut host)?;
        }
        let mut settled = deliver(&repo, id, &mut host, &mut rebaser)?;
        let refused = matches!(mode, Change::RejectedReview | Change::Moot);
        if mode == Change::Moot {
            assert!(settled["pending"].is_object());
            settled = finish_split(&repo, id, &mut host, &mut rebaser)?;
        }
        if refused {
            check_refused(&repo, id, mode, &settled, (&rebaser, &host))?;
        }
        if mode != Change::Moot {
            assert_eq!(rebaser.verify_fast, Some(true));
            check_history(&repo, id, mode, &original, rebaser.inner.model.reviews)?;
        }
        if refused {
            check_moved_telemetry(&repo, id, mode, true)?;
            return Ok(());
        }
        for _ in 0..SETTLE_STEPS_MAX {
            if settled.get("outcome").is_some() {
                break;
            }
            settled = deliver(&repo, id, &mut host, &mut rebaser)?;
        }
        assert_eq!(rebaser.verify_calls, 1);
        assert!(settled["outcome"] == "landed");
        if mode == Change::Overlap {
            assert!(!repo.state_dir.join("verify-count").exists());
            assert_eq!(intent::quarters(&repo, "review")?, [0, 2 * 8, 0]);
        }
        assert!(host.merges == 1 && host.branch.is_none());
        assert!(host.deletes >= 1, "{mode:?} left a temporary branch");
        check_moved_telemetry(&repo, id, mode, false)
    })
    .map(drop)
}

fn due_before_merge(repo: &Repo, id: u64, host: &mut MemHost) -> Result<()> {
    repo.accept(id, || Ok(&mut *host))?;
    let is_due = repo.is_recheck_due(symbiote_engine::now_ms()?);
    assert!(is_due, "no worker sees what the delivery waits for");
    assert_eq!(host.merges, 0, "merged a moved fix nobody proved again");
    Ok(())
}

fn finish_split(
    repo: &Repo,
    id: u64,
    host: &mut MemHost,
    probe: &mut RebaseProbe,
) -> Result<Value> {
    for _ in 0..SETTLE_STEPS_MAX {
        let step = deliver(repo, id, host, probe)?;
        assert_eq!(host.merges, 0);
        if step["outcome"].is_string() {
            return Ok(step);
        }
        assert!(step["pending"].is_object());
    }
    bail!("split never settled")
}

fn check_refused(
    repo: &Repo,
    id: u64,
    mode: Change,
    reply: &Value,
    (rebaser, host): (&RebaseProbe, &MemHost),
) -> Result<()> {
    let moot = mode == Change::Moot;
    assert_eq!(reply["outcome"], if moot { "stale" } else { "rejected" });
    assert_eq!(rebaser.verify_calls, u32::from(!moot));
    assert_eq!(host.merges, 0, "{mode:?} merged");
    assert!(host.branch.is_none());
    let blamed = super::intent::quarters(repo, "repair")?;
    assert_eq!(blamed, [0, 0, 2 * 4], "a vote alone is no proof");
    reopened::check_reopened(repo, id)
}

fn refused(case: Sample, moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = gates::survivor(dir.path(), case, true)?;
    if moved {
        advance(&repo, case, Change::Disjoint)?;
    } else {
        let old = "UPDATE line SET body = json_set(body, '$.verified_tree', NULL)
            WHERE kind = 'approval'";
        assert_eq!(repo.write(old, [])?, 1);
    }
    for fault in ["fail-verify", "reject-verify"] {
        fs::write(repo.state_dir.join(fault), "1")?;
    }
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut rebaser = RebaseProbe::new(case, Verdict::Approve)?;
    let mut step = || deliver(&repo, id, &mut host, &mut rebaser);
    for _ in 0..=usize::from(moved) {
        step()?;
    }
    let calls = repo.state_dir.join("verify-count");
    assert_eq!(fixture_text(calls)?.lines().count(), 1);
    let fault = step().expect_err("failing project verifier");
    assert!(fault.to_string().contains("project verification failed"));
    fs::remove_file(repo.state_dir.join("fail-verify"))?;
    waited(&repo)?;
    let settled = step()?;
    assert_eq!(settled["outcome"], "rejected");
    assert_eq!(settled["delivery"]["note"], "1.99 of 2 assertions");
    assert_eq!(verifier_calls(&repo)?, 3);
    assert_eq!(rebaser.dispatches, if moved { 3 } else { 0 });
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    reopened::check_reopened(&repo, id)?;
    fs::remove_file(repo.state_dir.join("reject-verify"))?;
    let case = Sample {
        before: "Math.max(n, limit)",
        after: "Math.min(limit, n)",
        ..case
    };
    reopened::told_why(&repo, case, &["1.99 of 2 assertions"])
}

fn lead_share(original: &Value) -> Result<Value> {
    let mut stages = original["stages"].clone();
    let all = stages.as_array_mut().context("missing stages")?;
    let first = all.iter().position(|stage| stage["action"] == "repair");
    let start = first.context("no shared draft")?;
    assert!(start > 0);
    let half = |value: &mut Value| {
        if let Some(total) = value.as_u64() {
            *value = json!(total.div_ceil(2));
        }
    };
    let apportion = |bill: &mut Value| {
        if bill.get("estimated_nano_usd").is_some() {
            half(&mut bill["estimated_nano_usd"]);
        }
        if let Some(price) = bill["reported_usd"].as_f64() {
            let nano = (price * 1e9).round() as u64;
            bill["reported_usd"] = json!(nano.div_ceil(2) as f64 / 1e9);
        }
    };
    for stage in &mut all[start..] {
        if stage["action"] != "publish" {
            half(&mut stage["duration_ms"]);
        }
        let meter = &mut stage["meter"];
        let calls = meter.get_mut("calls").and_then(Value::as_array_mut);
        if let Some(calls) = calls.filter(|calls| !calls.is_empty()) {
            for call in calls {
                apportion(call);
            }
        } else {
            apportion(meter);
        }
    }
    Ok(stages)
}

fn check_history(
    repo: &Repo,
    id: u64,
    mode: Change,
    original: &Value,
    reviews: usize,
) -> Result<()> {
    let repeated_review = mode == Change::RejectedReview;
    assert_eq!(reviews, if repeated_review { 2 } else { 0 });
    let trace = repo.inspect(id, false)?;
    let history = trace["prior_attempts"]
        .as_array()
        .context("missing history")?;
    assert_eq!(history.len(), if repeated_review { 3 } else { 2 });
    assert_eq!(history[0]["action"], "prove");
    assert_eq!(history[1]["action"], "verify");
    if repeated_review {
        assert_eq!(history[2]["action"], "review");
        assert_eq!(intent::quarters(repo, "review")?, [2, 0, 2 * 8]);
        assert_eq!(
            history[2]["meter"]["calls"].as_array().map(Vec::len),
            Some(reviews)
        );
    }
    if mode == Change::RejectedReview {
        assert_eq!(history[2]["result"], "rejected");
        assert_eq!(trace["stages"], lead_share(original)?);
    } else {
        let stages = original["stages"]
            .as_array()
            .context("missing original evidence")?;
        for prior in history {
            assert!(stages.contains(prior), "superseded evidence was lost");
        }
    }
    let report = repo.report(1)?;
    if mode == Change::Disjoint {
        assert_eq!(verifier_calls(repo)?, 2);
        let why = "No test of its own: the policy asks for none.";
        let said = trace["stages"].to_string();
        assert!(said.contains(why), "landed without a word: {said}");
    }
    assert_eq!(report["reproduced"], 1);
    assert_eq!(report["judge_approved"], 1);
    assert_eq!(report["stages"]["prove"]["attempts"], 2);
    assert_eq!(report["stages"]["verify"]["attempts"], 2);
    assert_eq!(
        report["stages"]["review"]["attempts"],
        if repeated_review { 2 } else { 1 }
    );
    if mode == Change::RejectedReview {
        reopened::told_why(repo, bun(), &["too narrow", "one more", r#""patch":"#])?;
    }
    Ok(())
}

fn proposal(repo: &Repo, case: Sample, mode: Change) -> Result<symbiote_engine::Record> {
    if mode == Change::Disjoint {
        counted_preflight(repo)?;
    } else {
        crate::delivery::preflight(repo)?;
    }
    let mut ctl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    pair::waiting(repo, case)?;
    let run = if mode == Change::CatalogShift {
        let mut team = Team {
            model: CatalogShiftModel { case, calls: 0 },
            sandbox: Disposable::new(case)?,
        };
        let run = ctl.round(&mut team)?.context("missing candidate")?;
        assert_eq!(team.model.calls, 8, "expected four review conversations");
        run
    } else {
        ctl.round(&mut script(case)?)?
            .context("missing candidate")?
    };
    assert!(run.outcome == Outcome::Ready, "candidate not ready");

    Ok(run)
}

fn advance(repo: &Repo, case: Sample, mode: Change) -> Result<()> {
    match mode {
        Change::Disjoint | Change::CatalogShift | Change::Withheld | Change::Untested => {
            fs::write(repo.root.join("other.ts"), "export const extra = 1\n")?;
            repo.git(&["add", "other.ts"])?;
            if let Some(rule) = mode.rule() {
                let policy = json!({ rule: true }).to_string();
                fs::write(repo.state_dir.join("policy.json"), policy)?;
            }
        }
        Change::Overlap | Change::RejectedReview => {
            fs::write(
                repo.root.join("range.ts"),
                format!("export const unrelated = 1\n{}", case.source),
            )?;
            repo.git(&["add", "range.ts"])?;
        }
        Change::RedMain | Change::Clash => {
            assert_eq!(case.runtime, Runtime::Bun);
            assert_eq!(case.path, "range.ts");
            fs::write(
                repo.root.join("package.json"),
                r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
            )?;
            let test = if mode == Change::Clash {
                "import { clampToMaximum } from './range'\n\
                test('preserve twenty', () => expect(clampToMaximum(20, 10)).toBe(20))\n"
            } else {
                "test('pre-existing failure', () => expect(1).toBe(2))\n"
            };
            let source = format!("import {{ test, expect }} from 'bun:test'\n{test}");
            fs::write(repo.root.join("other.test.ts"), source)?;
            fs::write(
                repo.root.join("range.ts"),
                format!("export const unrelated = 1\n{}", case.source),
            )?;
            repo.git(&["add", "package.json", "other.test.ts", "range.ts"])?;
        }
        Change::AlreadyFixed => {
            fs::write(
                repo.root.join("range.ts"),
                case.source.replace(case.before, case.after),
            )?;
            repo.git(&["add", "range.ts"])?;
        }
        Change::Moot => {
            let old = format!("namespace old {{\n{}}}\n", case.source);
            let sound = "export const clampToMaximum = (n: number, limit: number) => \
                Math.min(n, limit)\n";
            fs::write(repo.root.join("range.ts"), format!("{old}{sound}"))?;
            repo.git(&["add", "range.ts"])?;
        }
        Change::Conflict => {
            fs::write(
                repo.root.join("range.ts"),
                "export const clampToMaximum = (n: number, limit: number) => (n \
                    > limit ? n : limit)\n",
            )?;
            repo.git(&["add", "range.ts"])?;
        }
    }
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        &format!("{mode:?}"),
    ])?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Verdict {
    Full,
    Approve,
    Reject,
    Interrupted,
}

impl Change {
    fn rule(self) -> Option<&'static str> {
        match self {
            Change::Withheld => Some("proposals_only"),
            Change::Untested => Some("retain_regression"),
            _ => None,
        }
    }

    fn verdict(self) -> Verdict {
        match self {
            Change::RejectedReview => Verdict::Reject,
            _ => Verdict::Approve,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Twist {
    Late,
    Dirty,
    Guard,
    Once,
    Reworded,
    Long(char),
    Past,
}

struct RebaseProbe {
    twist: Option<Twist>,
    down: u32,
    dispatches: u32,
    inner: Team<ReviewCounter, Disposable>,
    verify_fast: Option<bool>,
    verify_calls: u32,
}

impl RebaseProbe {
    fn new(case: Sample, verdict: Verdict) -> Result<Self> {
        Ok(Self {
            inner: Team {
                model: ReviewCounter {
                    reviews: 0,
                    verdict,
                },
                sandbox: Disposable::new(case)?,
            },
            twist: None,
            down: 0,
            dispatches: 0,
            verify_calls: 0,
            verify_fast: None,
        })
    }
}

impl Workers for RebaseProbe {
    fn need(&self) -> f64 {
        self.inner.need()
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        if self.down > 0 {
            self.down -= 1;
            bail!("sandbox unavailable");
        }
        self.dispatches += 1;
        if matches!(step, Step::Verify(_)) {
            self.verify_fast = Some(sheet.fast);
            self.verify_calls += 1;
        }
        if matches!(step, Step::Review(_)) {
            assert_eq!(self.need(), script::NEED, "lost on its way");
            check_need(plan, script::NEED);
        }
        let reply = self.inner.execute(step, plan, snapshot, sheet)?;
        Ok(twisted::reply(&mut self.twist, reply, &mut sheet.meter))
    }
}

pub(super) fn deliver(
    repo: &Repo,
    id: u64,
    host: &mut MemHost,
    workers: &mut impl Workers,
) -> Result<Value> {
    deliver_at(repo, id, host, workers, ANY_TIME)
}

fn deliver_at(
    repo: &Repo,
    id: u64,
    host: &mut MemHost,
    workers: &mut impl Workers,
    at_ms: u64,
) -> Result<Value> {
    for _ in 0..RECHECKS_MAX {
        let Some(fix) = repo.take_recheck(at_ms, true, &|_| false) else {
            break;
        };
        fix.run(repo, workers)??;
    }
    repo.accept_with(id, at_ms, || Ok(Some(host)))
}

pub(super) fn settle(repo: &Repo, id: u64, workers: &mut impl Workers) -> Result<(String, u32)> {
    let mut host = MemHost {
        main: repo.base()?.head,
        real: Some(repo.clone()),
        split: Some((repo.clone(), id)),
        ..Default::default()
    };
    let (end, errors) = follow(repo, id, &mut host, workers)?;
    assert_eq!(errors, 0);
    assert!(host.merges <= 1);
    repo.git(&["merge", "-q", "--ff-only", &host.main])?;
    Ok((end, host.merges))
}

pub(super) fn follow(
    repo: &Repo,
    id: u64,
    host: &mut MemHost,
    probe: &mut impl Workers,
) -> Result<(String, u32)> {
    let (mut errors, mut last) = (0, None);
    for _ in 0..SETTLE_STEPS_MAX {
        match deliver(repo, id, host, probe) {
            Err(why) => {
                (errors, last) = (errors + 1, Some(why));
                waited(repo)?;
            }
            Ok(step) => {
                if let Some(outcome) = step["outcome"].as_str() {
                    return Ok((outcome.to_owned(), errors));
                }
            }
        }
    }
    bail!("a moved fix never settled: {last:?}")
}

fn waited(repo: &Repo) -> Result<usize> {
    let sql = "UPDATE line SET body = json_set(body, '$.left.after_ms', 0)
        WHERE body ->> '$.left.after_ms' > ?1";
    repo.write(sql, [symbiote_engine::now_ms()?])
}

pub(super) fn counted_preflight(repo: &Repo) -> Result<()> {
    const SCRIPT: &str = "cat >/dev/null\n\
        echo \"$1\" >> verify-count\n\
        test ! -f fail-verify || exit 1\n\
        test ! -f reject-verify || exec echo \"rejected\n1.99 of 2 assertions\"\n\
        printf \"verified\\n\"\n";
    const DIGEST: &str = "ddf91217883493fed0645256e22d1302aa652d0817bf27494a1be619f8f90584";
    crate::delivery::preflight(repo)?;
    crate::delivery::check_with(repo, [SCRIPT, DIGEST])
}

pub(super) fn verifier_calls(repo: &Repo) -> Result<usize> {
    Ok(fixture_text(repo.state_dir.join("verify-count"))?
        .lines()
        .count())
}

struct ReviewCounter {
    reviews: usize,
    verdict: Verdict,
}

impl Model for ReviewCounter {
    fn need(&self) -> f64 {
        script::NEED
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            self.reviews += 1;
            assert!(self.reviews <= 1 + interrupted::CUT_OFFS as usize);
            let yes = json!({"approve":true,"reason":"supported"});
            let payload = merge_payload(&q)?;
            let yes = pair::answer(&payload, yes);
            match self.verdict {
                Verdict::Full => {
                    let told = payload["instructions"].as_str().context("missing prompt")?;
                    assert!(told.contains("CLAIM CHECK"));
                    Ok(response(yes))
                }
                Verdict::Reject => Ok(response(pair::answer(
                    &payload,
                    json!({"approve":false,"reason":"regression","summary":"too narrow",
                        "differences":[{"who":"one more","where":"range.ts:1","worse":true}]}),
                ))),
                Verdict::Approve => Ok(response(yes)),
                Verdict::Interrupted if self.reviews == 1 => Ok(metered_response(
                    yes,
                    json!({"input_tokens":100, "output_tokens":20, "cost_usd":interrupted::USD}),
                )),
                Verdict::Interrupted => Err(symbiote_engine::BudgetStop::LOST.into()),
            }
        })
    }
}

#[derive(Clone, Copy, Default)]
enum Naming {
    Member(&'static str),
    #[default]
    Same,
    Each,
    Nothing,
}

#[derive(Clone, Default)]
pub(super) struct MemHost {
    main: String,
    real: Option<Repo>,
    branch: Option<(String, String)>,
    others: BTreeMap<String, String>,
    published: Vec<String>,
    pub(super) merged: Vec<String>,
    candidate: String,
    passed: Option<String>,
    parent: String,
    chain: BTreeMap<String, (String, String)>,
    pub(super) red: bool,
    told: BTreeMap<String, Gate>,
    faults: BTreeMap<String, Vec<(&'static str, &'static str)>>,
    checked: Vec<String>,
    pub(super) main_running: bool,
    branch_running: bool,
    pub(super) failures: u32,
    naming: Naming,
    lost_writes: u32,
    lost_write_seen: bool,
    late: Option<(String, String)>,
    staged: Vec<String>,
    denied: bool,
    refused: Option<String>,
    rerun: Option<String>,
    reruns: u32,
    attempts: BTreeMap<String, Vec<String>>,
    merges: u32,
    cancelled: Vec<String>,
    withdraw_verifier: Option<PathBuf>,
    deletes: u32,
    pub(super) kept: u32,
    frail: Option<Repo>,
    split: Option<(Repo, u64)>,
}

impl MemHost {
    fn failed_twice(&mut self, sha: String) {
        self.attempts.insert(sha.clone(), vec!["platform".into()]);
        self.faults.insert(sha, vec![("platform", "red")]);
    }

    pub(super) fn fail(&mut self, test: &'static str) {
        self.naming = Naming::Member(test);
        self.told.insert(self.candidate.clone(), Gate::Failed);
    }

    pub(super) fn at(main: String) -> Self {
        Self {
            main,
            ..Default::default()
        }
    }

    fn lose(&mut self, turn: u32) -> Result<()> {
        self.lost_write_seen |= self.lost_writes == turn;
        ensure!(self.lost_writes != turn, "GitHub transport failed");
        self.frail.as_ref().map_or(Ok(()), crash::lives)
    }
}

impl symbiote_engine::acceptance::Remote for &mut MemHost {
    fn current(&mut self, _: &symbiote_engine::acceptance::Policy) -> Result<String> {
        self.lose(SILENCE)?;
        Ok(self.main.clone())
    }
    fn stage(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        bundle: &symbiote_engine::acceptance::Bundle,
        parent: &str,
    ) -> Result<String> {
        let is_stacked = self.chain.contains_key(parent);
        ensure!(parent == self.main || is_stacked, "built on another fix");
        let proposal = bundle.ticket.proposal.as_ref();
        let sha = &proposal.context("missing proposal")?.commit;
        let count = self.staged.len();
        self.candidate = if let Some(repo) = &self.real {
            let message = format!("commit {count}");
            repo.git(&["commit-tree", &bundle.tree, "-p", parent, "-m", &message])?
        } else if self.staged.contains(sha) {
            format!("{count:040x}")
        } else {
            sha.clone()
        };
        self.staged.push(sha.clone());
        parent.clone_into(&mut self.parent);
        let link = (bundle.tree.clone(), parent.to_owned());
        self.chain.insert(self.candidate.clone(), link);
        Ok(self.candidate.clone())
    }
    fn publish(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
        head: &str,
    ) -> Result<()> {
        assert!(!self.others.contains_key(name));
        if let Some((old, tip)) = self.branch.take() {
            assert_ne!(old, name);
            assert!(self.others.insert(old, tip).is_none());
        }
        assert_eq!(self.candidate, head, "published below the tip");
        let made = Some((name.to_owned(), head.to_owned()));
        if self.lost_writes == 3 {
            self.late.clone_from(&made);
        }
        self.lose(3)?;
        self.lose(2)?;
        self.branch = made;
        if self.published.iter().any(|old| old == name) {
            self.failures = self.failures.saturating_sub(1);
        }
        self.published.push(name.to_owned());
        Ok(())
    }
    fn branch(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
    ) -> Result<Option<String>> {
        let found = self.branch.as_ref().filter(|(open, _)| open == name);
        let found = found.map(|(_, head)| head.clone());
        self.branch = self.late.take().or(self.branch.take());
        Ok(found.or_else(|| self.others.get(name).cloned()))
    }
    fn checks(
        &mut self,
        policy: &symbiote_engine::acceptance::Policy,
        branch: &str,
        head: &str,
    ) -> Result<Gate> {
        let is_main = branch == policy.branch;
        self.checked.push(head.to_owned());
        let gate = if policy.required(branch).is_empty() {
            Gate::Passed
        } else if let Some(gate) = self.told.get(head) {
            *gate
        } else if is_main && self.main_running || !is_main && self.branch_running {
            Gate::Running
        } else if self.red || self.failures > 0 && is_main == (self.merges > 0) {
            Gate::Failed
        } else {
            Gate::Passed
        };
        if !is_main {
            self.passed = (gate == Gate::Passed).then(|| head.to_owned());
        }
        Ok(gate)
    }
    fn verify(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        head: &str,
        tree: &str,
        base: &str,
    ) -> Result<()> {
        let link = (tree.to_owned(), base.to_owned());
        ensure!(self.chain.get(head) == Some(&link), "no such commit");
        if let Some(path) = self.withdraw_verifier.take() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    fn contains(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        head: &str,
        tip: &str,
    ) -> Result<bool> {
        let has = |repo: &Repo| {
            repo.git(&["merge-base", "--is-ancestor", head, tip])
                .is_ok()
        };
        let is_merged = self.merged.iter().any(|merged| merged == head);
        Ok(self.real.as_ref().map_or(is_merged, has))
    }
    fn merge(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        head: &str,
    ) -> Result<symbiote_core::accept::Merge> {
        self.lose(1)?;
        assert_eq!(self.passed.as_deref(), Some(head), "pushed unchecked");
        let sent = self.branch.as_ref().is_some_and(|(_, sha)| sha == head);
        assert!(
            sent || self.others.values().any(|sha| sha == head),
            "pushed another commit"
        );
        if self.refused.as_deref() == Some(head) {
            return Ok(symbiote_core::accept::Merge::Refused);
        }
        let mut at = head;
        while at != self.main {
            let link = self.chain.get(at);
            self.merged.push(at.to_owned());
            at = &link.expect("pushed past main").1;
        }
        self.merges += 1;
        self.main = head.to_owned();
        self.lose(MERGE_ANSWER)?;
        Ok(symbiote_core::accept::Merge::Confirmed)
    }
    fn rerun(
        &mut self,
        policy: &symbiote_engine::acceptance::Policy,
        tip: &str,
        history: &[&str],
    ) -> Result<Option<symbiote_core::accept::Checks>> {
        let (&head, earlier) = history.split_first().context("missing head")?;
        let mut now = self.results(policy, &policy.branch, head, None)?;
        if let Some(first) = self.attempts.get(head).cloned() {
            now.failed.retain(|name, _| first.contains(name));
            return Ok(Some(now));
        }
        if let Some(base) = earlier.first() {
            let before = self.results(policy, &policy.branch, base, None)?;
            if !now.failed.is_empty() && now.failed.keys().all(|k| before.failed.contains_key(k)) {
                return Ok(Some(now));
            }
        }
        if head != tip {
            return Ok(Some(Default::default()));
        }
        self.reruns += 1;
        self.rerun = Some(head.to_owned());
        if self.denied {
            return Ok(Some(Default::default()));
        }
        let first = self
            .faults
            .get(head)
            .into_iter()
            .flatten()
            .map(|(name, _)| name.to_string());
        self.attempts.insert(head.into(), first.collect());
        self.failures = self.failures.saturating_sub(1);
        Ok(None)
    }
    fn results(
        &mut self,
        policy: &symbiote_engine::acceptance::Policy,
        branch: &str,
        head: &str,
        _: Option<&symbiote_core::accept::Checks>,
    ) -> Result<symbiote_core::accept::Checks> {
        assert!(branch == policy.branch || branch.starts_with("symbiote/"));
        let mut results = symbiote_core::accept::Checks::default();
        for name in ["platform", "integration"] {
            results.passed.insert(name.to_owned());
        }
        for &(name, log) in self.faults.get(head).into_iter().flatten() {
            assert!(results.passed.remove(name));
            let failure = symbiote_core::accept::Refusal {
                text: log.into(),
                tests: log
                    .strip_prefix("(fail) ")
                    .map(String::from)
                    .into_iter()
                    .collect(),
            };
            assert!(results.failed.insert(name.into(), failure).is_none());
        }
        if branch == policy.branch || !results.failed.is_empty() {
            return Ok(results);
        }
        let open = Some((branch.to_owned(), head.to_owned()));
        let known = self.others.get(branch).is_some_and(|tip| tip == head);
        assert!(known || self.branch == open, "asked about another fix");
        self.lost_writes += u32::from(self.lost_writes == LOG);
        self.lose(SILENCE)?;
        let (name, text) = REFUSAL.split_once(":\n").context("missing check name")?;
        let failure = symbiote_engine::acceptance::Refusal {
            tests: match self.naming {
                Naming::Member(test) => vec![test.into()],
                Naming::Same => vec!["short lines".into()],
                Naming::Each => vec![format!("slow {}", self.failures)],
                Naming::Nothing => vec![],
            },
            text: match self.naming {
                Naming::Member(test) => format!("(fail) {test}"),
                _ => text.into(),
            },
        };
        results.failed.insert(name.into(), failure);
        Ok(results)
    }
    fn cancel(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
        head: &str,
    ) -> Result<()> {
        assert!(name.starts_with("symbiote/"));
        assert!(!head.is_empty());
        self.cancelled.push(head.to_owned());
        Ok(())
    }
    fn delete_branch(&mut self, _: &symbiote_engine::acceptance::Policy, name: &str) -> Result<()> {
        self.lose(4)?;
        if let Some((repo, id)) = &self.split {
            let saved = repo.review(*id)?;
            assert!(saved["pending"]["parts"].is_null(), "split not saved");
            if self.merges == 0 && saved["pending"].is_object() {
                assert_ne!(saved["pending"]["branch"], name);
            }
        }
        let is_kept = self.kept > 0;
        self.kept -= u32::from(is_kept);
        self.branch.take_if(|(open, _)| !is_kept && open == name);
        if !is_kept {
            self.others.remove(name);
            self.branch = self.branch.take().or_else(|| self.others.pop_first());
        }
        self.deletes += 1;
        let dies = self.real.as_ref().filter(|_| self.lost_writes == OUTAGE);
        dies.map_or(Ok(()), |repo| fuse::refuel(&repo.store(), 0))
    }
}

struct CatalogShiftModel {
    case: Sample,
    calls: usize,
}

impl Model for CatalogShiftModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let call = self.calls;
            self.calls += 1;
            let answer = match call {
                0 => {
                    json!({
                        "finding":{
                            "title": "clampToMaximum returns the larger input",
                            "kind": "security",
                            "severity": "high",
                            "claim": "exceeds upper bound",
                            "evidence": "range line 1",
                            "probe": self.case.probe
                        }
                    })
                }
                1 | 2 | 4..=7 => json!({"approve":true,"reason":"supported"}),
                3 => self.case.fix(),
                _ => bail!("unexpected call {call}"),
            };
            Ok(response(pair::answer(&merge_payload(&q)?, answer)))
        })
    }
}
