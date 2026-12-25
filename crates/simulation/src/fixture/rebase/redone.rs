use super::*;
use symbiote_core::Feedback;

const WHY: &str = "It rewrote a helper that other code uses";
const SOURCE: &str = "export const clampToMaximum = (n: number, limit: number) => \
    Math.max(n, limit)\n\n\n\nexport const one = 1\nexport const two = 2\n\n\n\n";
const SMALL: &str = "n < limit ? n : limit";
const LATER: &str = "export const six = 6\n";
const MIXED: &str = "export const spare = 3\n";
const NEEDS: &str = "import { test, expect } from 'bun:test'\nimport { spare } from './third'\n\
    test('spare', () => expect(spare).toBe(2))\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum After {
    Settled,
    MovedMain,
    Rewritten,
    WrongAgain,
    TooCostly,
    NeededElsewhere,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        source: SOURCE,
        before: "Math.max(n, limit)",
        after: "Math.min(limit, n)",
        ..case
    };
    for after in [
        After::Settled,
        After::MovedMain,
        After::Rewritten,
        After::WrongAgain,
        After::TooCostly,
        After::NeededElsewhere,
    ] {
        redone(case, after).with_context(|| format!("redone {after:?}"))?;
    }
    [false, true]
        .iter()
        .try_for_each(|is_known| tested(case, *is_known))
}

fn tested(case: Sample, is_known: bool) -> Result<()> {
    let metadata = sample(Runtime::Bun).metadata;
    let case = Sample { metadata, ..case };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut fix = case.fix();
    fix["invariant"] = json!("The limit is never passed.");
    let first = round(&repo, case, fix, None)?;
    let id = first.ticket.id;
    land(&repo, Some(first))?;
    commit(&repo, &[("range.ts", &(text(&repo)? + LATER))])?;
    if !is_known {
        assert_eq!(
            repo.write("DELETE FROM line WHERE kind = 'behaviour'", [])?,
            1
        );
    }
    let why = repo.redo(id, None).err().context("nobody wants a test")?;
    assert!(why.to_string().ends_with("the policy asks for none"));
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    repo.redo(id, None)?;
    let main = repo.base()?.head;
    let test = ["range.test.ts", "", case.probe];
    let change = [case.path, case.before, case.after];
    for (edit, end) in [
        (edits(&[change, test]), Outcome::NoRepair),
        (edits(&[test]), Outcome::Ready),
    ] {
        let mut edit = edit;
        edit["test"] = json!("limit");
        edit["invariant"] = json!("The lower number wins.");
        let run = round(&repo, case, edit, Some(""))?;
        assert_eq!(run.outcome, end);
        if end == Outcome::Ready {
            land(&repo, Some(run))?;
        }
    }
    let changed = repo.git(&["diff", "--name-only", &main, "HEAD"])?;
    assert_eq!(changed.trim(), "range.test.ts", "more than the test");
    let rules = repo.rows(Some(symbiote_core::line::Kind::Behaviour), None)?;
    assert_eq!(rules.len(), 1, "not one rule for one bug");
    Ok(())
}

fn redone(case: Sample, after: After) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    learn(&repo)?;
    let rest = ["third.ts", "helper.ts"].map(|path| (path, "export const spare = 1\n"));
    commit(&repo, &rest)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true,"max_files":2}"#)?;
    repo.policy(Some(&policy))?;
    let mut big = edits(&[
        [case.path, case.before, case.after],
        ["third.ts", "spare = 1", "spare = 2"],
        ["range.test.ts", "", case.probe],
    ]);
    big["test"] = json!("limit");
    big["invariant"] = json!("The lower number wins.");
    let run = round(&repo, case, big, None)?;
    let id = run.ticket.id;
    assert!(repo.redo(id, Some(WHY)).is_err(), "it is not merged");
    let fix = run.ticket.proposal.context("no proposal")?.commit;
    repo.git(&["merge", "-q", "--squash", &fix])?;
    commit(&repo, &[("helper.ts", MIXED)])?;
    repo.done(id, None, Some(&repo.base()?.head), None)?;
    let later = text(&repo)? + LATER;
    commit(&repo, &[(case.path, &later)])?;
    if after == After::NeededElsewhere {
        commit(&repo, &[("other.test.ts", NEEDS)])?;
    }
    charge(&repo, id)?;
    assert!(repo.redo(1, Some(" ")).is_err(), "no reason given");
    assert!(repo.redo(9, Some(WHY)).is_err(), "took back an unknown run");
    let why = repo
        .redo(id, None)
        .err()
        .context("asked for a second test")?;
    assert_eq!(why.to_string(), format!("run {id} brought its own test"));
    queue(&repo)?;
    let taken = json!(repo.redo(id, Some(WHY))?);
    let hunt = &repo.inspect(id - 1, false)?["stages"][0];
    assert_eq!(
        (&taken["body"]["undo"]["why"], &taken["body"]["finder"]),
        (&json!(WHY), &hunt["meter"]["model"])
    );
    let main = repo.base()?.head;
    match after {
        After::Settled => settled(&repo, case),
        After::MovedMain | After::Rewritten => moved(&repo, case, after),
        After::WrongAgain | After::TooCostly => {
            let wide = ["helper.ts", "spare = 3", "spare = 2"];
            let edit = edits(&[[case.path, case.before, SMALL], wide]);
            let count = if after == After::TooCostly { 1 } else { 3 };
            for _ in 0..count {
                assert!(open_bugs(&repo, true)?.len() <= 1);
                let run = round(&repo, case, edit.clone(), Some(WHY))?;
                assert_eq!(run.outcome, Outcome::NoRepair);
            }
            if after == After::TooCostly {
                charge(&repo, repo.last_run()?)?;
            }
            assert_eq!(repo.base()?.head, main, "lost the merged fix");
            passed_over(&repo, case, 0)
        }
        After::NeededElsewhere => {
            let run = round(&repo, case, small(case), Some(WHY))?;
            assert_eq!(run.outcome, Outcome::NoRepair, "broke what main can do");
            Ok(())
        }
    }
}

fn settled(repo: &Repo, case: Sample) -> Result<()> {
    let main = repo.base()?.head;
    let run = round(repo, case, small(case), Some(WHY))?;
    let id = run.ticket.id;
    assert_eq!(repo.base()?.head, main, "touched main before the new fix");
    assert_eq!(open_bugs(repo, false)?.len(), 1, "went behind the queue");
    let record = repo.inspect(id, false)?;
    let stages = record["stages"].as_array().context("missing stages")?;
    let actions: Vec<_> = stages.iter().filter_map(|s| s["action"].as_str()).collect();
    assert_eq!(actions[..3], ["prove", "judge", "repair"]);
    assert_eq!(record["changed"], json!([case.path, "third.ts"]));
    land(repo, Some(run))?;
    check_main(repo, case, LATER)?;
    assert_eq!(repo.git(&["rev-parse", "HEAD^"])?, main, "not one commit");
    assert!(open_bugs(repo, true)?.is_empty());
    for done in [id - 1, id] {
        assert!(repo.redo(done, Some(WHY)).is_err(), "took {done} back");
    }
    Ok(())
}

fn moved(repo: &Repo, case: Sample, after: After) -> Result<()> {
    crate::delivery::preflight(repo)?;
    let id = round(repo, case, small(case), Some(WHY))?.ticket.id;
    let end = format!("{LATER}export const seven = 7\n");
    let mut next = text(repo)?.replace(LATER, &end);
    if after == After::Rewritten {
        next = next.replace(case.after, "Math.min(limit, n, limit)");
    }
    commit(repo, &[(case.path, &next)])?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    if after == After::MovedMain {
        reopened::settle(repo, id, case, &mut host)?;
        repo.git(&["reset", "-q", "--hard", &host.main])?;
        return check_main(repo, case, &end);
    }
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let closed = deliver(repo, id, &mut host, &mut probe)?;
    assert_eq!(closed["outcome"], "stale");
    assert_eq!(host.merges, 0);
    let kept = open_bugs(repo, true)?;
    let undo = kept.first().and_then(|bug| bug.bug().ok()?.undo.as_ref());
    assert_eq!(undo.map(|undo| undo.why.as_str()), Some(WHY));
    passed_over(repo, case, 1)
}

fn passed_over(repo: &Repo, case: Sample, open: usize) -> Result<()> {
    assert_eq!(open_bugs(repo, true)?.len(), open);
    let next = round(repo, case, small(case), None)?;
    assert_eq!(next.ticket.target, "third.ts", "stuck on the request");
    Ok(())
}

fn check_main(repo: &Repo, case: Sample, end: &str) -> Result<()> {
    let expected = SOURCE.replace(case.before, SMALL) + end;
    assert_eq!(text(repo)?, expected);
    let other = fixture_text(repo.root.join("third.ts"))?;
    assert_eq!(other, "export const spare = 1\n", "half taken back");
    let mixed = fixture_text(repo.root.join("helper.ts"))?;
    assert_eq!(mixed, MIXED, "took somebody else's work back");
    let rules = repo.rows(Some(symbiote_core::line::Kind::Behaviour), None)?;
    assert_eq!(rules.len(), 1, "two rules for one bug");
    let kept = repo.git(&["ls-files", "*.test.ts"])?;
    assert_eq!(kept.lines().count(), 1, "the test of the bug: {kept}");
    Ok(())
}

fn small(case: Sample) -> Value {
    let mut fix = edits(&[[case.path, case.before, SMALL]]);
    fix["invariant"] = json!("The limit is never passed.");
    fix
}

fn text(repo: &Repo) -> Result<String> {
    fixture_text(repo.root.join("range.ts"))
}

fn commit(repo: &Repo, files: &[(&str, &str)]) -> Result<()> {
    for (path, text) in files {
        fs::write(repo.root.join(path), text)?;
        repo.git(&["add", path])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "by hand"])?;
    Ok(())
}

fn charge(repo: &Repo, id: u64) -> Result<()> {
    let mut run = repo.inspect(id, false)?;
    let meter = &mut run["stages"][0]["meter"];
    let is_called = meter["calls"].is_array();
    let bill = if is_called {
        &mut meter["calls"][0]
    } else {
        meter
    };
    (bill["input_tokens"], bill["output_tokens"]) = (json!(1), json!(1));
    bill["estimated_nano_usd"] = json!(symbiote_core::bug::NANO_USD_MAX);
    keep(repo, &run)?;
    repo.feedback(id, Feedback::Useful)?;
    Ok(())
}

fn queue(repo: &Repo) -> Result<()> {
    let probe = "import { test, expect } from 'bun:test'\nimport { spare } from './third'\n\
        test('spare', () => expect(spare).toBeGreaterThan(0))\n";
    let claim = json!({"title":"spare runs out","probe":probe});
    let bug = Bug {
        target: Some("third.ts".into()),
        runtime: Some(Runtime::Bun),
        claim: Some(serde_json::from_value(claim)?),
        ..Bug::default()
    };
    repo.add_row(&bug.draft())?;
    Ok(())
}

pub(super) fn round(
    repo: &Repo,
    case: Sample,
    edit: Value,
    why: Option<&'static str>,
) -> Result<symbiote_engine::Record> {
    let mut team = Team {
        model: Redoer {
            case,
            edit,
            why,
            repairs: 0,
        },
        sandbox: Disposable::new(case)?,
    };
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team)?.context("missing round")?;
    let undo = run.ticket.undo.as_ref().map(|undo| undo.why.as_str());
    assert_eq!(undo, why, "took the wrong work");
    Ok(run)
}

struct Redoer {
    case: Sample,
    edit: Value,
    why: Option<&'static str>,
    repairs: usize,
}

impl Redoer {
    fn check(&mut self, payload: &Value) -> Result<()> {
        self.repairs += 1;
        let source = payload["source"].as_str().context("missing source")?;
        assert!(source.contains(self.case.before), "the old fix is still in");
        if self.why.is_none() || self.repairs > 1 {
            return Ok(());
        }
        let prior = &payload["correction"]["prior"];
        assert!(prior["approved_patch"].is_null(), "copied it over");
        assert!(payload["change_diff"].is_null(), "showed the old fix");
        let fixed = payload["guidance"]["fixed_here"].to_string();
        assert!(!fixed.contains("upper bound"), "called it fixed");
        Ok(())
    }
}

impl Model for Redoer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let asked = payload["instructions"].as_str().unwrap_or_default();
            let yes = json!({"approve":true,"reason":"supported","summary":"ok"});
            let told = payload["request"].as_str().unwrap_or_default();
            assert!(told.ends_with(self.why.unwrap_or_default()), "{told}");
            assert_eq!(told.is_empty(), self.why.is_none());
            if asked.contains("Fix ONLY the single proven") {
                self.check(&payload)?;
                return Ok(response(self.edit.clone()));
            }
            if asked.contains("Audit the RAW PROPOSED") {
                return Ok(response(yes));
            }
            assert!(self.why.is_none(), "found or judged the bug again");
            if asked.contains("SKEPTICAL REFUTATION") {
                return Ok(response(yes));
            }
            let finding = json!({"title":"upper bound","probe":self.case.probe});
            Ok(response(json!({"finding":finding,"covered":model::NOTE})))
        })
    }
}
