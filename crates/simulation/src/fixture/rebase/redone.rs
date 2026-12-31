use super::*;

const SOURCE: &str = "export const clampToMaximum = (n: number, limit: number) => \
    Math.max(n, limit)\n\n\n\nexport const one = 1\nexport const two = 2\n\n\n\n";
const LATER: &str = "export const six = 6\n";

pub(super) fn replay(case: Sample) -> Result<()> {
    let case = Sample {
        source: SOURCE,
        before: "Math.max(n, limit)",
        after: "Math.min(limit, n)",
        ..case
    };
    for is_known in [false, true] {
        tested(case, is_known)?;
    }
    for line in [None, Some(case.after), Some("Math.min(limit, n, limit)")] {
        delivered(case, line).with_context(|| format!("main has {line:?} by now"))?;
    }
    Ok(())
}

fn merged(root: &Path, case: Sample) -> Result<(Repo, u64)> {
    let repo = init(root, case)?;
    let mut fix = case.fix();
    fix["invariant"] = json!("The limit is never passed.");
    pair::waiting(&repo, case)?;
    let first = round(&repo, case, fix, false)?;
    let id = first.ticket.id;
    assert!(repo.redo(id).is_err(), "it is not merged");
    land(&repo, Some(first))?;
    commit(&repo, &(text(&repo)? + LATER))?;
    let why = repo.redo(id).err().context("nobody wants a test")?;
    assert!(why.to_string().ends_with("the policy asks for none"));
    let policy = root.join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    Ok((repo, id))
}

fn test_only(case: Sample) -> Value {
    let mut edit = edits(&[["range.test.ts", "", case.probe]]);
    edit["test"] = json!("limit");
    edit["invariant"] = json!("The lower number wins.");
    edit
}

fn tested(case: Sample, is_known: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = merged(dir.path(), case)?;
    if !is_known {
        let sql = "DELETE FROM line WHERE kind = 'behaviour'
            AND words = 'The cap is never exceeded'";
        let gone = repo.write(sql, [])?;
        assert_eq!(gone, 1);
    }
    let hunt = &repo.inspect(id - 1, false)?["stages"][0]["meter"]["model"];
    found_again(&repo, id - 1)?;
    let bug = json!(repo.redo(id)?);
    assert_eq!(bug["body"]["finder"], *hunt, "nobody found it");
    let main = repo.base()?.head;
    let mut both = edits(&[
        [case.path, case.before, case.after],
        ["range.test.ts", "", case.probe],
    ]);
    both["test"] = json!("limit");
    let refused = round(&repo, case, both, true)?;
    assert_eq!(refused.outcome, Outcome::NoRepair, "changed the fix");
    for (sql, value) in [
        (
            "UPDATE line SET state = 'done', outcome = 'no_repair'
            WHERE kind = 'bug' AND body ->> '$.undo' IS NOT NULL AND run = ?1 AND ?2 > 0",
            1,
        ),
        (
            "UPDATE run SET record = json_set(record, '$.finished_ms',
            record ->> '$.finished_ms' - ?2) WHERE id = ?1",
            5 * symbiote_core::pace::DAY_MS,
        ),
    ] {
        assert_eq!(repo.write(sql, (refused.ticket.id, value))?, 1);
    }
    let run = round(&repo, case, test_only(case), true)?;
    let test = run.ticket.id;
    land(&repo, Some(run))?;
    only_its_test(&repo, &main)?;
    let why = repo.redo(test).err().context("asked for a second test")?;
    assert_eq!(why.to_string(), format!("run {test} brought its own test"));
    Ok(())
}

fn delivered(case: Sample, line: Option<&str>) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = merged(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    repo.redo(id)?;
    let id = round(&repo, case, test_only(case), true)?.ticket.id;
    if let Some(line) = line {
        let next = text(&repo)?.replace(case.after, line);
        commit(&repo, &(next + "export const seven = 7\n"))?;
    }
    let main = repo.base()?.head;
    let mut host = MemHost {
        main: main.clone(),
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Full)?;
    let (end, _) = follow(&repo, id, &mut host, &mut probe)?;
    if line.is_none_or(|line| line == case.after) {
        assert_eq!(probe.inner.model.reviews, 0);
        assert_eq!((&*end, host.merges), ("landed", 1));
        repo.git(&["reset", "-q", "--hard", &host.main])?;
        return only_its_test(&repo, &main);
    }
    assert_eq!((&*end, host.merges), ("stale", 0));
    let kept = open_bugs(&repo, true)?;
    let undo = kept.first().and_then(|bug| bug.bug().ok()?.undo.as_ref());
    assert!(undo.is_some(), "forgot the missing test");
    Ok(())
}

fn only_its_test(repo: &Repo, main: &str) -> Result<()> {
    let changed = repo.git(&["diff", "--name-only", main, "HEAD"])?;
    assert_eq!(changed.trim(), "range.test.ts", "more than the test");
    let rules = repo.rows(Some(symbiote_core::line::Kind::Behaviour), None)?;
    assert_eq!(rules.len(), 2, "not one rule for each bug");
    Ok(())
}

fn found_again(repo: &Repo, hunt: u64) -> Result<()> {
    for other in [
        "UPDATE stage SET record = json_set(record, '$.result', 'found', '$.meter.model', 'zz')
            WHERE run = ?1 AND nr = 0",
        "UPDATE run SET record = json_set(record, '$.fingerprint', (SELECT record ->>
            '$.fingerprint' FROM run WHERE id = ?1 + 1)) WHERE id = ?1",
    ] {
        assert_eq!(repo.write(other, [hunt])?, 1);
    }
    Ok(())
}

fn text(repo: &Repo) -> Result<String> {
    fixture_text(repo.root.join("range.ts"))
}

fn commit(repo: &Repo, text: &str) -> Result<()> {
    fs::write(repo.root.join("range.ts"), text)?;
    let how = ["-c", "commit.gpgSign=false", "commit", "-qam", "by hand"];
    repo.git(&how).map(drop)
}

pub(super) fn round(
    repo: &Repo,
    case: Sample,
    edit: Value,
    is_redone: bool,
) -> Result<symbiote_engine::Record> {
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team(case, edit, is_redone)?)?;
    let run = run.context("missing round")?;
    assert_eq!(run.ticket.undo.is_some(), is_redone, "took the wrong work");
    Ok(run)
}

pub(super) fn team(case: Sample, edit: Value, is_redone: bool) -> Result<impl Workers> {
    Ok(Team {
        model: model(case, edit, is_redone),
        sandbox: Disposable::new(case)?,
    })
}

pub(super) fn model(case: Sample, edit: Value, is_redone: bool) -> impl Model {
    Redoer {
        case,
        edit,
        is_redone,
    }
}

struct Redoer {
    case: Sample,
    edit: Value,
    is_redone: bool,
}

impl Model for Redoer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let asked = payload["instructions"].as_str().unwrap_or_default();
            let yes = json!({"approve":true,"reason":"supported","summary":"ok"});
            let told = payload["request"].as_str().unwrap_or_default();
            assert_eq!(
                told.contains("Write or approve only the test"),
                self.is_redone
            );
            if asked.contains("Fix the single proven bug at its root cause")
                || payload["evidence"]["bugs"].is_array()
            {
                let source = payload["source"].as_str().context("missing source")?;
                assert!(source.contains(self.case.before), "the fix is still in");
                assert!(payload["change_diff"].is_null(), "showed the fix");
                return Ok(response(pair::answer(&payload, self.edit.clone())));
            }
            if asked.contains("Audit the RAW PROPOSED") {
                return Ok(response(pair::answer(&payload, yes)));
            }
            assert!(!self.is_redone, "found or judged the bug again");
            if asked.contains("SKEPTICAL REFUTATION") {
                return Ok(response(yes));
            }
            let finding = json!({"title":"upper bound","probe":self.case.probe});
            Ok(response(json!({"finding":finding,"covered":model::NOTE})))
        })
    }
}
