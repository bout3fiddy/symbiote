use super::intent::{commit, start};
use super::*;
use std::cell::RefCell;
use symbiote_engine::Task;
use symbiote_providers::catalog::MODELS;

type Act = Box<dyn FnOnce() -> Result<()>>;
const GONE: &str = "docs/gone.md";
const WRITTEN: &str = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";

thread_local! {
    static BETWEEN: RefCell<(u32, Option<Act>)> = const { RefCell::new((0, None)) };
}

fn passed() -> bool {
    let act = BETWEEN.with_borrow_mut(|(passes, act)| {
        *passes += 1;
        act.take_if(|_| *passes == 2)
    });
    act.is_some_and(|act| act().is_err())
}

fn pick(repo: &Repo, held: &mut Held, act: Option<Act>) -> Result<Option<Task>> {
    let is_acting = act.is_some();
    BETWEEN.set((0, act));
    let task = Controller {
        repo,
        options: Options {
            turn: Some(symbiote_core::Stage::Find),
            stop: &passed,
            ..options()
        },
        emit: &mut |_| {},
    }
    .pick(held, MODELS)?;
    let (passes, left) = BETWEEN.take();
    assert!(left.is_none(), "one pass was enough");
    assert!(!is_acting || passes == 2, "{passes} passes");
    Ok(task)
}

fn target(repo: &Repo, task: Option<Task>) -> Result<String> {
    let run = task.context("nothing was picked")?.run;
    let run = repo.inspect(run, false)?;
    let target = run["run"]["target"].as_str().context("no target")?;
    assert!(!target.is_empty());
    Ok(target.to_owned())
}

pub(super) fn unread_past() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let bug = resume::found(sample(Runtime::Bun), None)?;
    let bug = repo.add_row(&bug.draft())?;
    let seed = repo.state_dir.join("seed.json");
    fs::write(&seed, "{")?;
    let mut held = Held::new();
    for _ in 0..2 {
        assert!(pick(&repo, &mut held, None).is_err(), "read a broken file");
        let sql = "SELECT json_array(misses, state) FROM line WHERE id = ?1";
        let known = repo.read::<(u32, String)>(sql, [bug])?;
        assert_eq!(known, [(0, "waiting".into())], "the bug pays for it");
    }
    fs::remove_file(&seed)?;
    let run = pick(&repo, &mut held, None)?.context("nothing was picked")?;
    let run = run.run;
    assert_eq!(repo.working()?[0].action, Action::Prove);
    assert_eq!(repo.recover(&|_| false)?, [run]);
    fs::write(&seed, "{")?;
    let mut held = Held::new();
    assert!(pick(&repo, &mut held, None).is_err(), "read a broken file");
    let known = repo.inspect(run, false)?;
    assert!(known["outcome"].is_null(), "the run pays for it");
    fs::remove_file(&seed)?;
    let next = pick(&repo, &mut held, None)?.context("nothing goes on")?;
    assert_eq!(next.run, run);
    Ok(())
}

pub(super) fn freed_between() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let mut held = Held::new();
    let first = pick(&repo, &mut held, None)?.context("nothing was picked")?;
    let (run, own) = (first.run, target(&repo, Some(first))?);
    assert_ne!(own, target(&repo, pick(&repo, &mut held, None)?)?);
    let known = repo.clone();
    let end = move || {
        let over = "UPDATE stage SET record = json_set(record, '$.duration_ms', 1,
            '$.result', 'interrupted') WHERE run = ?1";
        assert_eq!(known.write(over, [run])?, 1);
        assert_eq!(known.write("DELETE FROM next WHERE run = ?1", [run])?, 1);
        Ok(())
    };
    let next = pick(&repo, &mut held, Some(Box::new(end)))?;
    assert_eq!(target(&repo, next)?, own, "still takes the file for held");
    Ok(())
}

pub(super) fn moved_between() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let mut held = Held::new();
    for _ in 0..2 {
        pick(&repo, &mut held, None)?.context("nothing was picked")?;
    }
    let known = repo.clone();
    let text = "export const next = (n: number) => n + 1\n";
    let change = move || commit(&known, "added.ts", Some(text));
    let next = pick(&repo, &mut held, Some(Box::new(change)))?;
    assert_eq!(
        target(&repo, next)?,
        "added.ts",
        "goes by the commit of before"
    );
    Ok(())
}

pub(super) fn allowed_between() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let mut held = Held::new();
    let own = target(&repo, pick(&repo, &mut held, None)?)?;
    let other = ["range.ts", "other.ts"]
        .into_iter()
        .find(|path| *path != own);
    let other = other.context("one file only")?;
    let policy = repo.state_dir.join("policy.json");
    fs::write(&policy, json!({"exclude": [other]}).to_string())?;
    let allow = move || Ok(fs::remove_file(policy)?);
    let next = pick(&repo, &mut held, Some(Box::new(allow)))?;
    assert_eq!(target(&repo, next)?, other, "goes by the policy of before");
    Ok(())
}

pub(super) fn gone_between() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let mut held = Held::new();
    for _ in 0..2 {
        pick(&repo, &mut held, None)?.context("nothing was picked")?;
    }
    let document = Document {
        path: GONE.into(),
        oid: "0".repeat(40),
        part: 0,
        action: None,
        seen: None,
    };
    let promise = |source: &str| Body::promise(source.into(), format!("{source} says so."));
    for body in [
        Body::Project(document),
        promise("one.md"),
        promise("two.md"),
    ] {
        let row = repo.add_row(&Draft {
            parent: None,
            words: format!("{:?} {}", body.kind(), json!(body)),
            body,
            added_by: SYMBIOTE.into(),
            run: None,
        })?;
        assert_eq!(repo.write(WRITTEN, [row])?, 1);
    }
    let run = pick(&repo, &mut held, Some(Box::new(|| Ok(()))))?;
    let run = repo.inspect(run.context("nothing was picked")?.run, false)?;
    let rows = repo.above(run["run"]["row"].as_u64().context("no row")?)?;
    assert_eq!(rows[0].body.kind(), Kind::Project, "left out the step back");
    Ok(())
}
