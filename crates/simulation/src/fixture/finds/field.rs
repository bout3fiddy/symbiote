use super::*;
use symbiote_engine::PLACES_BYTES_MAX;
use symbiote_providers::budget;
use symbiote_providers::catalog::{GRANTS, KIMI};

fn portion(repo: &Repo, now: u64) -> Result<(u8, u64, u64)> {
    let money = repo.portion(&GRANTS[0], now, &|at| {
        budget::spent(&repo.state_dir, &repo.project(), at)
    })?;
    Ok((money.percent, money.limit, money.spent))
}

fn charge(repo: &Repo, id: u64, when: u64, amount: u64, result: &str) -> Result<()> {
    budget::index_days(&repo.state_dir)?;
    let paid = "INSERT INTO request (key, project, run, attempt, model, refusals, at_ms,
        closes_ms, ended_ms, settled_ms, charge)
        VALUES ('test', ?1, ?2, ?3, ?4, 0, ?3, ?3, ?3, ?3, json_object('answered',?5))";
    budget::store(&repo.state_dir).change(|db| {
        let params = (repo.project(), id, when, ERGO, amount * 1_000_000);
        assert_eq!(db.execute(paid, params)?, 1);
        Ok(())
    })?;
    let (hunter, found) = match result {
        "dry" => (ERGO, "no_finding"),
        _ => (KIMI, "found"),
    };
    let mut look = stage("hunt", found, &[(hunter, None, amount)]);
    look["started_ms"] = when.into();
    look["meter"]["calls"][0]["reads"] = json!([sample(Runtime::Bun).path]);
    let mut steps = vec![look];
    if result != "dry" {
        let mut vote = stage("judge", result, &[(ERGO, Some(result), 0)]);
        vote["meter"]["severity"] = json!("critical");
        vote["started_ms"] = (when + 2).into();
        let mut proof = stage("prove", "reproduced", &[(ERGO, None, 0)]);
        proof["started_ms"] = (when + 1).into();
        steps.extend([proof, vote]);
    }
    record(repo, id, 0, Outcome::NoFinding, json!(steps))?;
    let sql = "UPDATE run SET record = json_set(record, '$.run.search', ?2,
        '$.run.bug', ?3, '$.started_ms', ?4, '$.finished_ms', ?4 + 3) WHERE id = ?1";
    let search = (id > 1).then_some("map");
    let bug = (result != "dry").then_some(id);
    assert_eq!(repo.write(sql, (id, search, bug, when))?, 1);
    Ok(())
}

pub(super) fn money() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = now_ms()?;
    let mut levels = vec![];
    let costs = [1000, 1, 1, 1, 1, 260, 160, 200];
    let results = [
        "dry", "rejected", "approved", "approved", "approved", "dry", "dry", "dry",
    ];
    let mut total = 0;
    for (id, (amount, result)) in (1..).zip(costs.into_iter().zip(results)) {
        charge(&repo, id, now - 1000 + id * 10, amount, result)?;
        total += amount * 1_000_000;
        let (level, limit, spent) = portion(&repo, now)?;
        levels.push(level);
        assert!(limit <= total / 5);
        assert_eq!(spent, total - 1_000_000_000);
        assert_eq!(limit, total * u64::from(level) / 100);
    }
    assert_eq!(levels, [5, 5, 10, 20, 20, 10, 5, 5]);
    let later = now + symbiote_core::share::PERIOD_MS;
    assert_eq!(portion(&repo, later)?, (5, 0, 0));
    charge(&repo, 9, now, 1, "approved")?;
    charge(&repo, 10, now + 5, 300, "approved")?;
    assert_eq!(portion(&repo, now + 10)?.0, 20);
    assert_eq!(portion(&repo, later)?, (20, 60_000_000, 300_000_000));
    let before = later - 1;
    assert_eq!(portion(&repo, before)?, (20, 60_200_000, 301_000_000));
    Ok(())
}

pub(super) fn areas() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, 1000, "dry")?;
    let path = format!("fresh/{}", case.path);
    commit(&repo, &path, Some(case.source))?;
    let map = || {
        let plan = repo.plan(repo.discover(None)?, case.runtime)?;
        repo.search_map(&plan)
    };
    let text = map()?;
    let seen = |name: &str| text.lines().find(|line| line.starts_with(name));
    let old = seen(case.path).context("missing searched source")?;
    let new = seen(&path).context("missing changed source")?;
    assert!(old.contains("looks=1") && old.contains("models=1"), "{old}");
    assert!(
        new.contains("unsearched") && new.contains("changes=1"),
        "{new}"
    );
    for nr in 0..PLACES_BYTES_MAX / 32 {
        fs::write(dir.path().join(format!("{nr}{}", case.path)), case.source)?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["commit", "-qm", "more files"])?;
    let full = map()?;
    assert!(full.len() <= PLACES_BYTES_MAX);
    assert!(full.len() > PLACES_BYTES_MAX / 2);
    Ok(())
}

fn funded(repo: &Repo, held: &mut Held, crew: &Hunters) -> Result<Task> {
    let mut controller = Controller {
        repo,
        options: Options {
            grants: GRANTS,
            spent: &|at| budget::spent(&repo.state_dir, &repo.project(), at),
            hunts: Hunts::Wait,
            ..options()
        },
        emit: &mut |_| {},
    };
    controller
        .pick(held, crew.models())?
        .context("no funded search")
}

pub(super) fn empty() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, 1000, "dry")?;
    charge(&repo, 2, now_ms()? - 900, 1, "approved")?;
    charge(&repo, 3, now_ms()? - 800, 1, "dry")?;
    let path = format!("fresh/{}", case.path);
    fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":13}"#)?;
    for batch in 0..2 {
        for nr in 0..6 {
            let name = format!("z{batch}{nr}{}", case.path);
            fs::write(dir.path().join(name), case.source)?;
        }
        repo.git(&["add", "."])?;
        let text = format!("{}{}", case.source, "\n".repeat(batch));
        commit(&repo, &path, Some(&text))?;
    }
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    assert_eq!(plan.companions.len(), 12);
    let read = json!({"command":format!("cat {path}")});
    let mut report = found("not run", case.probe);
    report["finding"]["kind"] = json!("bug");
    report["finding"]["target"] = json!(case.path);
    let mut crew = team(&[read, report, nothing()], "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::NoFinding)
    );
    assert!(crew.model.hunts.is_empty());
    assert_eq!(crew.model.asked[0].model, KIMI);
    assert!(listed(&repo, Kind::Bug)?.is_empty());
    let map = repo.search_map(&plan)?;
    let row = map
        .lines()
        .find(|line| line.starts_with(&path))
        .context("missing read")?;
    assert!(row.contains("looks=1"), "{row}");
    Ok(())
}

pub(super) fn blocked() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, 1000, "dry")?;
    commit(&repo, &format!("other/{}", case.path), Some(case.source))?;
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    commit(&repo, &plan.recipe.probe_path, Some("taken"))?;
    let crew = team(&[nothing()], "supported")?;
    let task = funded(&repo, &mut Held::new(), &crew)?;
    assert_eq!(repo.working()?[0].action, Action::Hunt);
    let run = repo.inspect(task.run, false)?;
    assert_ne!(run["run"]["search"], "map", "{run}");
    assert!(run["run"]["row"].is_u64(), "{run}");
    Ok(())
}

pub(super) fn entrance(proves: bool) -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, 1000, "dry")?;
    if !proves {
        commit(
            &repo,
            case.path,
            Some(&case.source.replace(case.before, case.after)),
        )?;
    }
    commit(&repo, &format!("other/{}", case.path), Some(case.source))?;
    let plan = repo.plan_for_target(repo.discover(None)?, case.runtime, case.path, None, None)?;
    let path = &plan.recipe.probe_path;
    let probe = case.probe;
    let write = format!("cat >{path} <<'END'\n{probe}\nEND");
    let write = if proves {
        write
    } else {
        format!("cat >{} <<'END'\n{}\nEND\n{write}", case.path, case.source)
    };
    let run = plan.recipe.probe_command.join(" ");
    let answer = json!({"finding":{"title":"upper bound","kind":"bug","target":case.path,
        "severity":"critical"}});
    let asks = [json!({"command":write}), json!({"command":run}), answer];
    let mut crew = team(&asks, "supported")?;
    crew.model.severity = Some(Severity::Critical);
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    let id = task.run;
    assert_eq!(act(&repo, &mut held, task, &mut crew)?, None);
    assert_eq!(repo.hunts_today()?, 1);
    let first = &crew.model.asked[0];
    assert!(first.messages.contains("changes="), "no field map");
    assert_eq!(first.model, ERGO);
    assert!(listed(&repo, Kind::Bug)?.is_empty(), "listed before proof");
    held.clear();
    let repo = Repo::open(dir.path())?;
    let mut other = resume::found(case, None)?;
    other.target = Some(format!("other/{}", case.path));
    other.harm = Some(Severity::High);
    repo.add_row(&other.draft())?;
    let proof = pick(&repo, &mut held, &crew)?;
    assert_eq!(proof.run, id, "a critical proof waited behind a high one");
    assert_eq!(repo.working()?[0].action, Action::Prove);
    let end = act(&repo, &mut held, proof, &mut crew)?;
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 1 + usize::from(proves));
    if !proves {
        assert_eq!(end, Some(Outcome::Unproven));
        return Ok(());
    }
    assert_eq!(end, None);
    let map = repo.search_map(&plan)?;
    assert!(map.contains("critical/bug/open=1"), "{map}");
    assert!(!map.contains("upper bound"));
    held.clear();
    let judge = pick(&repo, &mut held, &crew)?;
    assert_eq!(
        judge.run, id,
        "a critical judgment waited behind a high proof"
    );
    assert_eq!(repo.working()?[0].action, Action::Judge);
    assert_eq!(finish(&repo, &mut held, judge, &mut crew)?, Outcome::Ready);
    let writer = crew.model.asked.iter().find(|call| call.step == "repair");
    assert!(!writer.context("no writer")?.messages.contains("changes="));
    credit(&repo, id)?;
    landed(&repo, 1)
}

fn credit(repo: &Repo, id: u64) -> Result<()> {
    let now = now_ms()?;
    let money = repo.portion(&GRANTS[0], now, &|at| {
        assert_eq!(at, now, "read the ledger again for a saved look");
        budget::spent(&repo.state_dir, &repo.project(), at)
    })?;
    assert_eq!(money.percent, 10);
    repo.feedback(id, symbiote_core::Feedback::FalsePositive)?;
    assert_eq!(portion(repo, now)?.0, 5);
    repo.feedback(id, symbiote_core::Feedback::Useful)?;
    assert_eq!(portion(repo, now)?.0, 10);
    Ok(())
}
