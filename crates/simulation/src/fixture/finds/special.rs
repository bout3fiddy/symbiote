use super::field::{POOL_MILLI, bill, charge, funded};
use super::*;
use std::collections::BTreeSet;
use symbiote_core::schedule::{SLOTS, Slot};
use symbiote_core::share::strongest;
use symbiote_providers::budget;
use symbiote_providers::catalog::{GRANTS, MODELS, tier};

const MAP_WARN: &str = "Finish your strongest lead and run its probe while room remains.";
const MAP_WARN_LEGACY: &str = "Stop reading new areas. Take your strongest suspicion, write its \
    test and run it now. Read on only for what that test needs.";
const ORDINARY_WARN: &str = "are left in this conversation.";
const FINISH: &str = "You are out of turns or context.";
const ROUTE_RULE: &str = "Take one route at a time through real usage: name the suspicion and \
    test it before you open another area.";
const CLIP_CMD: &str = "printf '%040000d\\n' 0";

pub(in crate::fixture) fn replay() -> Result<()> {
    assert!(!MAP_WARN.is_empty());
    assert!(!MAP_WARN_LEGACY.is_empty());
    assert!(!ROUTE_RULE.is_empty());
    parts(&[
        prompt,
        byte_warning,
        ordinary_warning,
        turn_warning,
        probe_across_warning,
        super::special_context::byte_thresholds,
        super::special_context::resume_and_corrections,
        super::special_context::wire_batch_safety,
        super::special_context::checkpoint_and_repair_bounds,
        super::special_context::controller_terminal_rejection,
        trial,
        cost_swap,
        gate,
    ])
}

pub(super) fn setup(root: &Path, case: Sample, pool: u64) -> Result<Repo> {
    assert!(pool > 0);
    let repo = init(root, case)?;
    charge(&repo, 1, now_ms()? - 1000, pool, "dry")?;
    commit(&repo, &format!("other/{}", case.path), Some(case.source))?;
    assert_eq!(repo.last_run()?, 1);
    Ok(repo)
}

fn prompt() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let mut crew = team(&[nothing()], "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::NoFinding)
    );
    let messages: Vec<Value> = serde_json::from_str(&crew.model.asked[0].messages)?;
    let stage: Value = serde_json::from_str(messages[2]["content"].as_str().context("no stage")?)?;
    let told = stage["instructions"].as_str().context("no instructions")?;
    let text = told.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains(ROUTE_RULE), "{text}");
    assert!(!text.contains("Follow real usage across files."));
    assert!(text.contains("preliminary tests"));
    assert!(text.contains("Run probe_command for that test alone as your final tool call."));
    assert!(text.contains("Report only an assertion you saw fail."));
    Ok(())
}

fn byte_warning() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let mut hunts = vec![json!({"command": CLIP_CMD}); 53];
    hunts.push(nothing());
    let mut crew = team(&hunts, "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::NoFinding)
    );
    let asked = &crew.model.asked;
    assert_eq!(asked.len(), hunts.len());
    let warn_at = asked
        .iter()
        .position(|call| call.messages.contains(MAP_WARN))
        .context("missing map byte warning")?;
    let finish_at = asked
        .iter()
        .position(|call| call.messages.contains(FINISH))
        .context("missing forced finish")?;
    assert!((44..=48).contains(&warn_at), "warned at {warn_at}");
    assert!((50..=53).contains(&finish_at), "finished at {finish_at}");
    assert!(!asked[warn_at - 1].messages.contains(MAP_WARN));
    assert!(!asked[warn_at].messages.contains(FINISH));
    let last = &asked.last().context("no calls")?.messages;
    assert!(last.contains(FINISH), "missing forced finish");
    assert_eq!(last.matches(MAP_WARN).count(), 1, "repeated map warning");
    assert!(!last.contains(ORDINARY_WARN));
    Ok(())
}

fn ordinary_warning() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunts = vec![json!({"command": CLIP_CMD}); 22];
    hunts.push(nothing());
    let mut crew = team(&hunts, "")?;
    let mut held = Held::new();
    let task = pick(&repo, &mut held, &crew)?;
    assert_eq!(
        finish(&repo, &mut held, task, &mut crew)?,
        Outcome::NoFinding
    );
    let asked = &crew.model.asked;
    assert_eq!(asked.len(), hunts.len());
    assert!(!asked[15].messages.contains(ORDINARY_WARN));
    let last = &asked.last().context("no calls")?.messages;
    assert!(!last.contains(MAP_WARN));
    assert_eq!(last.matches(ORDINARY_WARN).count(), 1);
    Ok(())
}

fn turn_warning() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let mut hunts: Vec<_> = (0..240)
        .map(|at| json!({"command": format!(": turn {at}")}))
        .collect();
    hunts.push(nothing());
    let mut crew = team(&hunts, "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::NoFinding)
    );
    let asked = &crew.model.asked;
    assert_eq!(asked.len(), 241);
    assert!(
        asked[..210]
            .iter()
            .all(|c| !c.messages.contains(MAP_WARN) && !c.messages.contains(FINISH))
    );
    assert!(asked[210].messages.contains(MAP_WARN));
    assert!(!asked[210].messages.contains(FINISH));
    assert!(
        asked[211..240]
            .iter()
            .all(|c| c.messages.matches(MAP_WARN).count() == 1 && !c.messages.contains(FINISH))
    );
    assert!(asked[240].messages.contains(FINISH));
    assert_eq!(asked[240].messages.matches(MAP_WARN).count(), 1);
    ordinary_turn_warning()
}

fn ordinary_turn_warning() -> Result<()> {
    let other = tempdir()?;
    let plain = one(other.path())?;
    let mut ordinary: Vec<_> = (0..91)
        .map(|at| json!({"command": format!(": turn {at}")}))
        .collect();
    ordinary.push(nothing());
    let mut control = team(&ordinary, "")?;
    let mut held = Held::new();
    let task = pick(&plain, &mut held, &control)?;
    assert_eq!(
        finish(&plain, &mut held, task, &mut control)?,
        Outcome::NoFinding
    );
    let asked = &control.model.asked;
    assert_eq!(asked.len(), 92);
    assert!(
        asked[..90]
            .iter()
            .all(|c| !c.messages.contains(MAP_WARN) && !c.messages.contains(ORDINARY_WARN))
    );
    assert!(asked[90].messages.contains(ORDINARY_WARN));
    assert!(!asked[90].messages.contains(MAP_WARN));
    assert_eq!(asked[91].messages.matches(ORDINARY_WARN).count(), 1);
    assert!(!asked[91].messages.contains(FINISH));
    Ok(())
}

fn probe_across_warning() -> Result<()> {
    let warn_calls = probe_crossing(44, MAP_WARN)?;
    let finish_calls = probe_crossing(51, FINISH)?;
    probe_across_legacy_warning()?;
    assert!(warn_calls > 44);
    assert!(finish_calls > warn_calls);
    Ok(())
}

fn probe_across_legacy_warning() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let plan = repo.plan_for_target(repo.discover(None)?, case.runtime, case.path, None, None)?;
    let path = &plan.recipe.probe_path;
    let write = format!("cat >{path} <<'END'\n{}\nEND", case.probe);
    let run = plan.recipe.probe_command.join(" ");
    let answer = json!({"finding":{"title":"upper bound","kind":"bug","target":case.path,
        "severity":"critical"}});
    let mut crew = team(
        &[
            json!({"command": write}),
            json!({"command": run}),
            Value::Null,
        ],
        "supported",
    )?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    let id = task.run;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Interrupted)
    );
    let raw = repo.read::<Value>(
        "SELECT json(record) FROM talk WHERE run = ?1 AND who = 'hunt'",
        [id],
    )?;
    let mut record = raw.into_iter().next().context("missing talk")?;
    record["messages"]
        .as_array_mut()
        .context("missing messages")?
        .push(json!({"User": MAP_WARN_LEGACY}));
    let sql = "UPDATE talk SET record = ?2 WHERE run = ?1 AND who = 'hunt'";
    assert_eq!(repo.write(sql, (id, record.to_string()))?, 1);
    assert_eq!(
        repo.write("UPDATE next SET after_ms = 0 WHERE run = ?1", [id])?,
        1
    );
    let mut resume = team(&[answer], "supported")?;
    let task = funded(&repo, &mut held, &resume)?;
    assert_eq!(task.run, id);
    assert_eq!(
        act(&repo, &mut held, task, &mut resume)?,
        Some(Outcome::Written)
    );
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 1);
    Ok(())
}

fn probe_crossing(clips: usize, notice: &str) -> Result<usize> {
    assert!(clips > 0);
    assert!(!notice.is_empty());
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let plan = repo.plan_for_target(repo.discover(None)?, case.runtime, case.path, None, None)?;
    let path = &plan.recipe.probe_path;
    let noisy = format!("console.log('x'.repeat(40000))\n{}", case.probe);
    let write = format!("cat >{path} <<'END'\n{noisy}\nEND");
    let run = plan.recipe.probe_command.join(" ");
    let answer = json!({"finding":{"title":"upper bound","kind":"bug","target":case.path,
        "severity":"critical"}});
    let mut hunts = vec![json!({"command": CLIP_CMD}); clips];
    hunts.extend([json!({"command": write}), json!({"command": run}), answer]);
    let mut crew = team(&hunts, "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Written)
    );
    let asked = &crew.model.asked;
    assert_eq!(asked.len(), hunts.len());
    assert!(!asked[asked.len() - 2].messages.contains(notice));
    assert!(asked[asked.len() - 1].messages.contains(notice));
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 1);
    Ok(asked.len())
}

fn map_run(repo: &Repo, id: u64, when: u64, model: &str, cost: u64, won: bool) -> Result<()> {
    assert!(id > 1);
    assert!(!model.is_empty());
    bill(repo, id, when, &json!({"answered": 1_000_000}).to_string())?;
    let found = if won { "found" } else { "no_finding" };
    let mut look = stage("hunt", found, &[(model, None, cost)]);
    look["started_ms"] = when.into();
    look["meter"]["calls"][0]["reads"] = json!([sample(Runtime::Bun).path]);
    let mut steps = vec![look];
    if won {
        let mut proof = stage("prove", "reproduced", &[(model, None, 0)]);
        proof["started_ms"] = (when + 1).into();
        let mut vote = stage("judge", "approved", &[(model, Some("approved"), 0)]);
        vote["meter"]["severity"] = json!("critical");
        vote["started_ms"] = (when + 2).into();
        steps.extend([proof, vote]);
    }
    let outcome = if won {
        Outcome::Landed
    } else {
        Outcome::NoFinding
    };
    record(repo, id, 0, outcome, json!(steps))?;
    let sql = "UPDATE run SET record = json_set(record, '$.run.search', 'map',
        '$.run.bug', ?2, '$.started_ms', ?3, '$.finished_ms', ?3 + 3,
        '$.fingerprint', ?4) WHERE id = ?1";
    let bug = won.then_some(id);
    let fp = won.then(|| format!("{id:064x}"));
    assert_eq!(repo.write(sql, (id, bug, when, fp))?, 1);
    Ok(())
}

fn trial() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI * 10)?;
    let now = now_ms()?;
    let top = strongest(MODELS, tier);
    assert!(top.len() >= 2);
    let lead = top[0];
    map_run(&repo, 100, now - 500, lead, 1, true)?;
    for id in 101..=123 {
        map_run(&repo, id, now - 600 + id, lead, 1, false)?;
    }
    let mut picked = BTreeSet::new();
    for _ in 0..24 {
        let mut crew = team(&[nothing()], "supported")?;
        let mut held = Held::new();
        let task = funded(&repo, &mut held, &crew)?;
        assert_eq!(
            act(&repo, &mut held, task, &mut crew)?,
            Some(Outcome::NoFinding)
        );
        let model = crew.model.asked[0].model.clone();
        assert!(top.contains(&model.as_str()), "non-top model {model}");
        picked.insert(model);
    }
    assert!(picked.len() >= 2, "locked into one model: {picked:?}");
    Ok(())
}

fn pick_with_costs(models: &[&str], cheap: usize) -> Result<String> {
    assert!(models.len() >= 2);
    assert!(cheap < models.len());
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = setup(dir.path(), case, POOL_MILLI * 10)?;
    let now = now_ms()?;
    let mut id = 100;
    for (slot, model) in models.iter().enumerate() {
        let cost = if slot == cheap { 100 } else { 10_000 };
        for round in 0..10 {
            map_run(&repo, id, now - 600 + id, model, cost, round % 2 == 1)?;
            id += 1;
        }
    }
    let crew = team(&[nothing()], "supported")?;
    let task = funded(&repo, &mut Held::new(), &crew)?;
    let run = repo.inspect(task.run, false)?;
    assert_eq!(run["run"]["search"], "map");
    run["run"]["finder"]
        .as_str()
        .map(str::to_owned)
        .context("missing finder")
}

fn cost_swap() -> Result<()> {
    let models = strongest(MODELS, tier);
    assert!(models.len() >= 2);
    let first = pick_with_costs(&models, 0)?;
    let second = pick_with_costs(&models, 1)?;
    assert_eq!(first, models[0]);
    assert_eq!(second, models[1]);
    assert_ne!(first, second);
    Ok(())
}

fn add_bug(repo: &Repo, case: Sample, harm: Option<Severity>) -> Result<u64> {
    let mut bug = resume::found(case, None)?;
    bug.target = Some(case.path.into());
    bug.harm = harm;
    assert_eq!(bug.harm, harm);
    let id = repo.add_row(&bug.draft())?;
    assert!(id > 0);
    Ok(id)
}

fn gate() -> Result<()> {
    let case = sample(Runtime::Bun);
    gate_medium_and_active(case)?;
    for harm in [Some(Severity::High), Some(Severity::Critical), None] {
        gate_blocking_bug(case, harm)?;
    }
    gate_mixed_report(case)?;
    gate_front_late(case)?;
    assert!(Severity::Medium < Severity::High);
    assert!(Severity::High < Severity::Critical);
    Ok(())
}

fn gate_medium_and_active(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let bug_id = add_bug(&repo, case, Some(Severity::Medium))?;
    let offered = repo.offered(now_ms()?)?;
    assert!(offered.iter().any(|row| {
        row.id == bug_id
            && row.kind == Kind::Bug
            && row.rank == Rank::Own
            && row.harm == Some(Severity::Medium)
    }));
    let crew = team(&[nothing()], "supported")?;
    let mut held = Held::new();
    let first = funded(&repo, &mut held, &crew)?;
    let first_run = repo.inspect(first.run, false)?;
    assert_eq!(first_run["run"]["search"], "map");
    assert!(first_run["run"]["bug"].is_null());
    let second = funded(&repo, &mut held, &crew)?;
    let second_run = repo.inspect(second.run, false)?;
    assert_ne!(second.run, first.run);
    assert!(second_run["run"]["search"].is_null());
    assert_eq!(second_run["run"]["bug"], bug_id);
    Ok(())
}

fn gate_blocking_bug(case: Sample, harm: Option<Severity>) -> Result<()> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let bug_id = add_bug(&repo, case, harm)?;
    let crew = team(&[nothing()], "supported")?;
    let task = funded(&repo, &mut Held::new(), &crew)?;
    let run = repo.inspect(task.run, false)?;
    assert!(run["run"]["search"].is_null(), "bypassed {harm:?}: {run}");
    assert_eq!(run["run"]["bug"], bug_id);
    Ok(())
}

fn gate_mixed_report(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let medium = add_bug(&repo, case, Some(Severity::Medium))?;
    report(
        &repo,
        "reported issue without a test",
        Some(case.path),
        None,
    )?;
    let offered = repo.offered(now_ms()?)?;
    assert!(offered.iter().any(|row| {
        row.kind == Kind::Invariant && row.rank == Rank::Report && row.harm.is_none()
    }));
    assert!(offered.iter().any(|row| {
        row.id == medium && row.kind == Kind::Bug && row.harm == Some(Severity::Medium)
    }));
    let crew = team(&[nothing()], "supported")?;
    let task = funded(&repo, &mut Held::new(), &crew)?;
    let run = repo.inspect(task.run, false)?;
    assert!(run["run"]["search"].is_null(), "bypassed report: {run}");
    assert!(run["run"]["row"].is_u64());
    assert_eq!(repo.working()?[0].action, Action::Find);
    Ok(())
}

fn gate_front_late(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    add_bug(&repo, case, Some(Severity::Medium))?;
    let crew = team(&[nothing()], "supported")?;
    let late = std::cell::OnceCell::new();
    let mut flags = [false; SLOTS];
    flags[Slot::Front as usize] = true;
    let flow = symbiote_engine::Flow {
        at_ms: now_ms()?,
        counts: Default::default(),
        rechecks: 0,
        held: 0,
        late: flags,
        costs: [1; 2],
    };
    assert!(late.set(flow).is_ok());
    let spent_calls = std::sync::atomic::AtomicUsize::new(0);
    let mut ctrl = Controller {
        repo: &repo,
        options: Options {
            flow: Some(late),
            grants: GRANTS,
            spent: &|at, runs| {
                spent_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                budget::spent(&repo.state_dir, &repo.project(), at, runs)
            },
            hunts: Hunts::Wait,
            ..options()
        },
        emit: &mut |_| {},
    };
    assert!(ctrl.pick(&mut Held::new(), crew.models())?.is_none());
    assert_eq!(spent_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    Ok(())
}
