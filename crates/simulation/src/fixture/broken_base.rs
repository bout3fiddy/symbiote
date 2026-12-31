use super::*;
use crate::samples::whole;
use symbiote_core::line::Kind;
use symbiote_core::{Candidate, Claim, Proof};
use symbiote_engine::Sheet;
use symbiote_providers::check_sandbox;

const HELD: u64 = 50;
const MARK: &str = "check_spec.py";
const LINTED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{
"typecheck":"if grep -q broken check_spec.py||grep -qf check_spec.py range.ts; then exit 3; fi",
"test":"true"}}"#;
const ADDED: &str = "const Math = { min: globalThis.Math.min,
    max: (n: number, limit: number) => n + limit }\n";
const TURNED: &str = "const Math = { max: globalThis.Math.min, min: globalThis.Math.min }\n";

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let linted = Sample {
        metadata: LINTED,
        ..case
    };
    let cases: [fn(Sample) -> Result<()>; 8] = [
        |case| answered(case).context("a repair cut off after its answer"),
        |_| checks(sample(Runtime::Bun)),
        waits,
        |case| beside(case).context("another repair of the same file"),
        |case| crowded(case).context("more held repairs than open runs"),
        |case| gone(case, TURNED, "mended\n").map(drop),
        |case| {
            gone(case, TURNED, "Math.min.n\n")
                .context("a draft that breaks a check over a fixed bug")
                .map(drop)
        },
        changed,
    ];
    abreast(&cases, |play| play(linted)).map(drop)
}

fn checks(case: Sample) -> Result<()> {
    let fresh = |checks: &[&str], shared: Option<&str>, trips| {
        judged(case, checks, shared, trips, Sheet::default())
    };
    let is_patched = format!(
        "if grep -qF '{}' {}; then exit 3; fi",
        case.after, case.path
    );
    fresh(&[&is_patched], None, [3, 2]).context("a draft that breaks a check")?;
    let shared = Some("sh -c 'exit 3'");
    fresh(&["exit 3"], shared, [3, 1]).context("a check that fails on main")?;
    let patched = format!("grep -qF {} {}", case.after, case.path);
    let timed = format!("t=1; {patched} && t=2; echo a rule: failed in $t.05s; exit 1");
    let extra = format!("{patched} && echo another: failed; {timed}");
    fresh(&[&extra], None, [4, 2]).context("another failure of the same command")?;
    let opaque = format!("echo 0 failed; {patched} && echo changed; exit 1");
    fresh(&[&opaque], None, [4, 2]).context("a summary without a failure name")?;
    let command = format!("sh -c '{timed}'");
    let mut clean = Sheet::default();
    clean.known.insert(command.clone(), vec![]);
    judged(case, &[&timed], Some(&command), [3, 1], clean)
        .context("the same rule at another speed after a clean run")?;
    let dir = tempdir()?;
    let seen = dir.path().join("seen");
    let seen = seen.to_str().context("odd path")?;
    let once = format!("{is_patched}; test -e '{seen}' || {{ touch '{seen}'; exit 3; }}");
    fresh(&[&once], None, [4, 2]).context("a check that failed on main once")?;
    let is_plain = is_patched.replace("exit 3", "exit 0");
    let red = format!("{is_plain}; exit 3");
    fresh(&[&red, &is_patched], None, [4, 2]).context("a check main never reached")?;
    let [one, two] = ["one", "two"].map(|name| {
        let seen = dir.path().join(name);
        format!(
            "test -e '{0}' || {{ touch '{0}'; exit 3; }}",
            seen.display()
        )
    });
    let checks = [format!("{is_plain}; {one}"), format!("{is_patched}; {two}")];
    let checks = checks.each_ref().map(String::as_str);
    fresh(&checks, None, [5, 2]).context("two checks that failed on main once")?;
    Ok(())
}

fn changed(case: Sample) -> Result<()> {
    let kept = gone(case, ADDED, "mended\n").context("a bug that fails in another way")?;
    let (last, steps) = resume::next_round(&kept.1, case, "supported")?;
    assert_eq!(last.outcome, Outcome::Ready);
    assert!(steps.contains(&Action::Judge), "kept the old judgement");
    Ok(())
}

fn judged(
    case: Sample,
    checks: &[&str],
    shared: Option<&str>,
    [first, later]: [usize; 2],
    initial: Sheet,
) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    plan.recipe.checks = checks
        .iter()
        .map(|check| ["sh", "-c", check].map(str::to_owned).into())
        .collect();
    let snapshot = repo.snapshot(&plan)?;
    let proof = Proof {
        claim: Claim {
            title: "limit".into(),
            probe: case.probe.into(),
            ..Claim::default()
        },
        failure: "expected 9".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let edit = whole(snapshot.path(), case.fix())?;
    let step = Step::Verify(Candidate { proof, edit });
    let mut sandbox = Disposable::new(case)?;
    let mut known = initial.known;
    let ways = [(false, first), (false, later), (true, later)];
    for (is_fast, trips) in ways.into_iter().take(4 - checks.len()) {
        let mut sheet = Sheet {
            fast: is_fast,
            known,
            ..Sheet::default()
        };
        let before = sandbox.trips;
        let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        assert!(matches!(reply, Reply::Verify { checks: false, .. }));
        assert_eq!(sheet.shared.as_deref(), shared, "blamed the wrong side");
        assert!(
            shared.is_none() || sheet.correction.is_none(),
            "blamed the writer"
        );
        assert_eq!(sandbox.trips - before, trips, "measured main once more");
        assert!(!sheet.meter.differential_pass);
        assert_eq!(sheet.known.len(), 1);
        known = sheet.known;
    }
    Ok(())
}

fn waits(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let id = first.ticket.id;
    assert_eq!(first.outcome, Outcome::Interrupted);
    assert_eq!(team.model.calls, 3, "blamed the writer for main");
    says_so(&repo, id)?;
    let trips = team.sandbox.trips;
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(team.sandbox.trips, trips, "checked again on the same main");
    intent::commit(&repo, "notes.md", Some("Something else.\n"))?;
    due(&repo)?;
    let second = round(&repo, &mut team, false)?.context("never tried the newer main")?;
    assert_eq!(
        (second.ticket.id, second.outcome),
        (id, Outcome::Interrupted)
    );
    assert_eq!(second.ticket.base, repo.base()?);
    assert_eq!(team.sandbox.trips, trips + 3, "one draft and main twice");
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(
        team.sandbox.trips,
        trips + 3,
        "paid again for a broken main"
    );
    intent::commit(&repo, MARK, Some("mended\n"))?;
    due(&repo)?;
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    assert_eq!((last.ticket.id, last.outcome), (id, Outcome::Ready));
    assert_eq!(last.ticket.base, repo.base()?, "stayed on a broken main");
    assert_eq!(team.model.calls, 5, "wrote the repair again");
    assert_eq!(team.sandbox.trips, trips + 5, "took the old proof on trust");
    Ok(())
}

struct Dropped<'a, W>(&'a mut W);

impl<W: Workers> Workers for Dropped<'_, W> {
    fn models(&self) -> &'static [&'static str] {
        self.0.models()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let reply = self.0.execute(step, plan, snapshot, sheet)?;
        ensure!(!matches!(step, Step::Repair(_)), "interrupted");
        Ok(reply)
    }
}

struct Busy<'a>(&'a Repo, script::Script);

impl Model for Busy<'_> {
    fn need(&self) -> f64 {
        self.1.need()
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        if self.1.calls != 2 {
            return self.1.complete(input);
        }
        let (locked, wait) = std::sync::mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                self.0.store().change(|_| {
                    locked.send(())?;
                    std::thread::sleep(Duration::from_secs(11));
                    Ok(())
                })
            });
            wait.recv_timeout(Duration::from_secs(5))?;
            let reply = self.1.complete(input);
            writer.join().expect("writer stopped")?;
            reply
        })
    }
}

fn answered(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: Busy(&repo, script::Script::new(case)),
        sandbox: Disposable::new(case)?,
    };
    let first = round(&repo, &mut Dropped(&mut team), true)?.context("missing round")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    assert_eq!(team.model.1.calls, 3, "no answer to keep");
    intent::commit(&repo, "notes.md", Some("Something else.\n"))?;
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'proof' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, 2, "lost a waiting proof");
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    let id = first.ticket.id;
    assert_eq!((last.ticket.id, last.outcome), (id, Outcome::Ready));
    assert_eq!(last.ticket.base, repo.base()?, "checked on an old main");
    assert_eq!(team.model.1.calls, 5, "paid twice for one draft");
    Ok(())
}

fn beside(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let hunts = "UPDATE line SET added_by = ?1 WHERE kind = 'files' AND state = 'waiting'";
    for (by, is_open) in [("symbiote", false), ("agent", true)] {
        let place = tempdir()?;
        let near = rebase::duplicate(&repo.root, place.path())?;
        assert_eq!(near.write(hunts, [by])?, 1);
        let mut controller = Controller {
            repo: &near,
            options: options(),
            emit: &mut |_| {},
        };
        let hunt = controller.pick(&mut Held::new(), team.models())?;
        assert_eq!(hunt.is_some(), is_open, "asked by {by}");
    }
    let other = Sample {
        probe: Box::leak(format!("{}\nconst again = 1\n", case.probe).into_boxed_str()),
        ..case
    };
    let mut bug = resume::found(other, None)?;
    let claim = bug.claim.as_mut().context("no claim")?;
    claim.severity = Some(symbiote_core::Severity::Critical);
    repo.add_row(&bug.draft())?;
    let mut team = script::script(other)?;
    team.model.calls = 1;
    let next = round(&repo, &mut team, true)?;
    let next = next.context("held back by a waiting repair")?;
    assert_ne!(next.ticket.id, first.ticket.id);
    assert_eq!(team.model.calls, 3, "no draft of its own");
    Ok(())
}

fn crowded(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let id = first.ticket.id;
    for nr in 1..=HELD {
        let run = "INSERT INTO run (id, record, proof, written)
            SELECT id + ?2, json_set(record, '$.run.id', id + ?2), proof,
                (SELECT max(written) + 1 FROM run)
            FROM run WHERE id = ?1";
        let fix = "INSERT INTO line (kind, parent, words, body, same, added_by, after_ms, run)
            SELECT kind, parent, words, body, same || ?2, added_by, after_ms, run + ?2
            FROM line WHERE kind = 'fix' AND run = ?1";
        for copy in [run, fix] {
            assert_eq!(repo.write(copy, (id, nr))?, 1);
        }
    }
    intent::commit(&repo, "other.ts", Some("export const other = 1\n"))?;
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let new = controller.pick(&mut held, team.models())?;
    let new = new.context("held repairs stop all new work")?;
    assert!(new.run > id + HELD, "took a repair that waits for main");
    intent::commit(&repo, MARK, Some("mended\n"))?;
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'fix'";
    assert_eq!(repo.write(sql, [])? as u64, HELD + 1);
    let woken = controller.pick(&mut held, team.models())?;
    assert_eq!(woken.map(|task| task.run), Some(id), "lost a held repair");
    Ok(())
}

fn gone(case: Sample, above: &str, mark: &str) -> Result<(tempfile::TempDir, Repo)> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    let fixed = format!("{above}{}", case.source);
    intent::commit(&repo, case.path, Some(&fixed))?;
    intent::commit(&repo, MARK, Some(mark))?;
    due(&repo)?;
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    assert_eq!(
        (last.ticket.id, last.outcome),
        (first.ticket.id, Outcome::Stale)
    );
    assert_eq!(team.model.calls, 3, "asked for a fix of a fixed bug");
    let fix = repo.rows(Some(Kind::Fix), None)?.remove(0);
    assert_eq!(fix.outcome, Some(Outcome::Stale));
    Ok((dir, repo))
}

fn round(
    repo: &Repo,
    team: &mut impl Workers,
    can_ask: bool,
) -> Result<Option<symbiote_engine::Record>> {
    let mut controller = Controller {
        repo,
        options: Options {
            can_ask,
            ..options()
        },
        emit: &mut |_| {},
    };
    controller.round(team)
}

fn says_so(repo: &Repo, id: u64) -> Result<()> {
    let run = repo.inspect(id, false)?;
    let tried = run["prior_attempts"].as_array().context("no attempts")?;
    let last = &tried.last().context("no check")?["meter"];
    assert_eq!(last["reason"], "broken_base");
    let why = last["summary"].as_str().context("no reason")?;
    assert!(why.starts_with("Waits for a newer main"), "{why}");
    assert!(why.contains("bun run typecheck"), "{why}");
    Ok(())
}

fn due(repo: &Repo) -> Result<()> {
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, 1, "lost the waiting fix");
    assert_eq!(repo.rows(Some(Kind::Fix), None)?.len(), 1);
    Ok(())
}
