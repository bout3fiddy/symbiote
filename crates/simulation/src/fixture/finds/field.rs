use super::*;
use symbiote_core::dispatch::Fault;
use symbiote_core::pace::DAY_MS;
use symbiote_core::request::{HOLD_NANO_USD, LOST_NANO_USD};
use symbiote_core::schedule::{SLOTS, Slot};
use symbiote_core::share::{
    CAP, Evidence, PERIOD_MS, RESERVE, SEED, Spent, admits, earned, permille, strongest,
};
use symbiote_engine::{Basis, PLACES_BYTES_MAX, Sheet};
use symbiote_providers::budget;
use symbiote_providers::catalog::{DEEPSEEK, GLM, GRANTS, INKLING, KIMI, MODELS, tier};

pub(super) const POOL_MILLI: u64 = 25_000;

fn portion(repo: &Repo, now: u64) -> Result<symbiote_core::share::Earnings> {
    assert!(now > 0);
    let money = repo.portion(&GRANTS[0], now, &|at, runs| {
        budget::spent(&repo.state_dir, &repo.project(), at, runs)
    })?;
    assert!(money.permille <= CAP);
    Ok(money)
}

pub(super) fn bill(repo: &Repo, id: u64, when: u64, charge: &str) -> Result<()> {
    budget::index_days(&repo.state_dir)?;
    let sql = "INSERT INTO request (key, project, run, attempt, model, refusals, at_ms,
        closes_ms, ended_ms, settled_ms, charge)
        VALUES ('test', ?1, ?2, ?3, ?4, 0, ?3, ?3, ?5, ?5, ?6)";
    budget::store(&repo.state_dir).change(|db| {
        let ended = (!charge.is_empty()).then_some(when);
        let raw = (!charge.is_empty()).then_some(charge);
        let params = (repo.project(), id, when, ERGO, ended, raw);
        assert_eq!(db.execute(sql, params)?, 1);
        Ok(())
    })
}

pub(super) fn charge(repo: &Repo, id: u64, when: u64, amount: u64, result: &str) -> Result<()> {
    bill(
        repo,
        id,
        when,
        &json!({"answered": amount * 1_000_000}).to_string(),
    )?;
    let (hunter, found) = match result {
        "dry" => (ERGO, "no_finding"),
        _ => (KIMI, "found"),
    };
    let mut look = stage("hunt", found, &[(hunter, None, amount)]);
    look["started_ms"] = when.into();
    look["meter"]["calls"][0]["reads"] = json!([sample(Runtime::Bun).path]);
    let mut steps = vec![look];
    if result != "dry" {
        let mut vote = stage("judge", "approved", &[(ERGO, Some("approved"), 0)]);
        vote["meter"]["severity"] = json!("critical");
        vote["started_ms"] = (when + 2).into();
        let mut proof = stage("prove", "reproduced", &[(ERGO, None, 0)]);
        proof["started_ms"] = (when + 1).into();
        steps.extend([proof, vote]);
    }
    let outcome = match result {
        "landed" | "approved" => Outcome::Landed,
        "ready" => Outcome::Ready,
        "duplicate" => Outcome::Duplicate,
        _ => Outcome::NoFinding,
    };
    record(repo, id, 0, outcome, json!(steps))?;
    let sql = "UPDATE run SET record = json_set(record, '$.run.search', ?2,
        '$.run.bug', ?3, '$.started_ms', ?4, '$.finished_ms', ?4 + 3,
        '$.fingerprint', ?5) WHERE id = ?1";
    let search = (id > 1).then_some("map");
    let bug = (result != "dry").then_some(id);
    let fp = (result != "dry").then(|| format!("{id:064x}"));
    assert_eq!(repo.write(sql, (id, search, bug, when, fp))?, 1);
    Ok(())
}

fn check_admits() {
    let huge = u64::MAX / 2;
    assert!(admits(
        Spent {
            own: 0,
            total: huge
        },
        Spent {
            own: 0,
            total: huge
        },
        CAP,
        RESERVE
    ));
    let exact_2h = Spent {
        own: 0,
        total: RESERVE * 5,
    };
    let exact_day = Spent {
        own: 0,
        total: RESERVE * 50,
    };
    assert!(admits(exact_2h, exact_day, SEED, RESERVE));
    let over_2h = Spent {
        own: 1,
        total: RESERVE * 5,
    };
    assert!(!admits(over_2h, exact_day, SEED, RESERVE));
    assert!(!admits(exact_2h, exact_day, 0, RESERVE));
    let even = Evidence {
        serious: 1.0,
        usd: 1.0,
    };
    assert_eq!(permille(even, even, 0.0), SEED);
    let twice = Evidence {
        serious: 2.0,
        usd: 1.0,
    };
    assert_eq!(permille(twice, even, 0.0), 65);
}

fn check_monotonic_and_probe() {
    let room = [
        Spent {
            own: 0,
            total: RESERVE * 100,
        },
        Spent {
            own: 0,
            total: RESERVE * 100,
        },
    ];
    let base = vec![
        (false, 10, 1_000_000_000),
        (true, 4, 500_000_000),
        (false, 0, 1_000_000_000),
    ];
    let mut prev = earned(&base, room, 0).permille;
    assert!(prev > SEED && prev <= CAP);
    for dry_runs in 1..=60 {
        let mut cohort = vec![(true, 0, 500_000_000); dry_runs];
        cohort.extend(&base);
        let next = earned(&cohort, room, 0);
        assert!(
            next.permille <= prev,
            "rose at {dry_runs}: {} > {prev}",
            next.permille
        );
        prev = next.permille;
    }
    assert_eq!(prev, 0, "never decayed to zero");
    let dry = vec![(true, 0, 500_000_000); 50];
    let blocked = earned(&dry, room, DAY_MS - 1);
    assert_eq!(blocked.permille, 0);
    assert!(!blocked.admitted);
    let probed = earned(&dry, room, DAY_MS);
    assert_eq!(probed.permille, 0);
    assert!(probed.admitted);
    let tight = [
        Spent {
            own: 0,
            total: RESERVE * 4,
        },
        room[1],
    ];
    assert!(!earned(&dry, tight, DAY_MS).admitted);
}

fn check_cohort_symmetry() {
    let room = [
        Spent {
            own: 0,
            total: RESERVE * 100,
        },
        Spent {
            own: 0,
            total: RESERVE * 100,
        },
    ];
    let small = vec![(true, 4, 1_000_000_000), (false, 1, 1_000_000_000)];
    let large = vec![
        (true, 4, 1_000_000_000),
        (false, 10, 10_000_000_000),
        (false, 10, 10_000_000_000),
    ];
    let a = earned(&small, room, 0);
    let b = earned(&large, room, 0);
    assert_eq!(a.permille, b.permille);
    assert!(a.permille > SEED);
}

pub(super) fn money() -> Result<()> {
    check_admits();
    check_monotonic_and_probe();
    check_cohort_symmetry();
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = now_ms()?;
    charge(&repo, 1, now - 1000, POOL_MILLI, "dry")?;
    let first = portion(&repo, now)?;
    assert_eq!(first.permille, SEED);
    assert!(first.admitted);
    bill(&repo, 2, now - 500, "")?;
    bill(&repo, 3, now - 400, "\"refused\"")?;
    bill(&repo, 4, now - 300, r#"{"lost":true}"#)?;
    bill(
        &repo,
        5,
        now - DAY_MS,
        &json!({"answered": 999_000_000u64}).to_string(),
    )?;
    bill(
        &repo,
        6,
        now - PERIOD_MS - 10,
        &json!({"answered": 7_000_000u64}).to_string(),
    )?;
    let [hours, day] = budget::spent(&repo.state_dir, &repo.project(), now, &[2, 4])?;
    let own_expected = HOLD_NANO_USD + LOST_NANO_USD;
    assert_eq!(hours.own, own_expected);
    assert_eq!(day.own, own_expected);
    assert_eq!(hours.total, POOL_MILLI * 1_000_000 + own_expected);
    assert_eq!(day.total, hours.total + 7_000_000);
    charge(&repo, 7, now - 200, 100, "landed")?;
    assert!(portion(&repo, now)?.permille > SEED);
    let later = now + PERIOD_MS + 1;
    let moved = portion(&repo, later)?;
    assert_eq!(moved.hours, Spent::default());
    assert!(!moved.admitted);
    assert_eq!(moved.permille, 0);
    assert_eq!(moved.own.serious, 0.0);
    assert!(moved.day.total > 0);
    Ok(())
}

pub(super) fn legacy_account() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let now = now_ms()?;
    charge(&repo, 1, now - 1000, POOL_MILLI, "dry")?;
    charge(&repo, 2, now - 500, 100, "landed")?;
    let account = json!({
        "total": 25_000_000_000u64,
        "bills": [[now - 500, 100_000_000u64]],
        "confirmed": [now - 498, "critical"],
    });
    let sql = "UPDATE run SET record = json_set(record, '$.run.account', json(?1))
        WHERE id = 2";
    assert_eq!(repo.write(sql, [account.to_string()])?, 1);
    let mut raw = repo
        .read::<Value>("SELECT record FROM trace WHERE id = 2", [])?
        .pop()
        .context("missing legacy trace row")?;
    assert!(raw["run"]["account"].is_object());
    let loaded = repo.inspect(2, false)?;
    assert_eq!(loaded["run"]["id"], 2);
    assert_eq!(loaded["run"]["search"], "map");
    assert!(loaded["run"]["account"].is_null());
    assert!(portion(&repo, now)?.permille > SEED);
    let trace: symbiote_engine::Trace = serde_json::from_value(raw.clone())?;
    assert_eq!(trace.run.id, 2);
    raw["unknown_field"] = json!(true);
    assert!(serde_json::from_value::<symbiote_engine::Trace>(raw).is_err());
    Ok(())
}

fn seed_pair_hunt(repo: &Repo, id: u64, when: u64, paths: &[&str]) -> Result<()> {
    let mut look = stage("hunt", "no_finding", &[(ERGO, None, 10)]);
    look["started_ms"] = when.into();
    look["meter"]["calls"][0]["reads"] = json!(paths);
    record(repo, id, 0, Outcome::NoFinding, json!([look]))?;
    let sql = "UPDATE run SET record = json_set(record, '$.started_ms', ?2,
        '$.finished_ms', ?2 + 1) WHERE id = ?1";
    assert_eq!(repo.write(sql, (id, when))?, 1);
    Ok(())
}

fn seed_defects(repo: &Repo, case: Sample) -> Result<()> {
    let add = |title: &str,
               severity: Severity,
               state: &str,
               outcome: Option<&str>,
               run: Option<u64>|
     -> Result<u64> {
        let mut bug = resume::found(case, None)?;
        bug.target = Some(case.path.into());
        bug.harm = Some(severity);
        bug.claim.as_mut().context("claim")?.title = title.into();
        let id = repo.add_row(&bug.draft())?;
        let sql = "UPDATE line SET state = ?2, outcome = ?3, run = ?4 WHERE id = ?1";
        assert_eq!(repo.write(sql, (id, state, outcome, run))?, 1);
        Ok(id)
    };
    record(repo, 20, 0, Outcome::Landed, json!([]))?;
    let returned_id = add(
        "came back",
        Severity::High,
        "done",
        Some("landed"),
        Some(20),
    )?;
    let sql = "UPDATE run SET record = json_set(record, '$.run.bug', ?2,
        '$.feedback', 'regressed') WHERE id = ?1";
    assert_eq!(repo.write(sql, (20u64, returned_id))?, 1);
    add(
        "verify fail",
        Severity::Medium,
        "done",
        Some("regression"),
        None,
    )?;
    add("alpha crit", Severity::Critical, "waiting", None, None)?;
    Ok(())
}

fn seed_pairs(dir: &Path, repo: &Repo, case: Sample) -> Result<()> {
    for [left, right, msg] in [
        ["a/one.ts", "b/two.ts", "pair ab"],
        ["c/one.ts", "d/two.ts", "pair cd"],
    ] {
        for rel in [left, right] {
            let full = dir.join(rel);
            fs::create_dir_all(full.parent().context("dir")?)?;
            fs::write(full, case.source)?;
        }
        repo.git(&["add", "."])?;
        repo.git(&["commit", "-qm", msg])?;
    }
    for nr in 0..17 {
        let folder = dir.join(format!("wide{nr}"));
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("f.ts"), case.source)?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["commit", "-qm", "too wide"])?;
    Ok(())
}

pub(super) fn areas() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let fixed_ms = 1_700_000_000_000u64;
    charge(&repo, 1, fixed_ms, POOL_MILLI, "dry")?;
    let path = format!("fresh/{}", case.path);
    commit(&repo, &path, Some(case.source))?;
    seed_pairs(dir.path(), &repo, case)?;
    seed_pair_hunt(&repo, 2, fixed_ms + 1000, &["c/one.ts", "d/two.ts"])?;
    seed_defects(&repo, case)?;
    let map = || {
        let plan = repo.plan(repo.discover(None)?, case.runtime)?;
        repo.search_map(&plan)
    };
    let text = map()?;
    assert_eq!(text, map()?, "non-deterministic map");
    let seen = |name: &str| text.lines().find(|line| line.starts_with(name));
    let old = seen(case.path).context("missing searched source")?;
    let new = seen(&path).context("missing changed source")?;
    assert!(old.contains("looks=2") && old.contains("models=1"), "{old}");
    assert!(
        old.contains("last=2023-11-14") && !old.contains("h "),
        "{old}"
    );
    assert!(
        old.contains("critical/bug/open=1 high/bug/returned=1 medium/bug/open=1"),
        "{old}"
    );
    assert!(
        new.contains("unsearched") && new.contains("changes=1"),
        "{new}"
    );
    let ab = text
        .find("interface a/ <-> b/ together=1 unsearched")
        .context("missing ab")?;
    let cd = text
        .find("interface c/ <-> d/ together=1 looks=1")
        .context("missing cd")?;
    assert!(ab < cd, "searched pair came before unsearched");
    assert!(
        !text.contains("interface wide0/"),
        "wide commit not skipped"
    );
    let mut bad = repo.plan(repo.discover(None)?, case.runtime)?;
    bad.base.head = "deadbeef".repeat(5);
    assert!(repo.search_map(&bad).is_err(), "hid git failure");
    for nr in 0..PLACES_BYTES_MAX / 32 {
        fs::write(dir.path().join(format!("{nr}{}", case.path)), case.source)?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["commit", "-qm", "more files"])?;
    let full = map()?;
    assert!(full.len() <= PLACES_BYTES_MAX);
    assert!(full.len() > PLACES_BYTES_MAX / 2);
    assert!(full.contains("interface a/ <-> b/"));
    Ok(())
}

fn seed_run(
    repo: &Repo,
    (id, hunt, bug): (u64, u64, Option<u64>),
    (search, outcome, severity): (Option<&str>, Outcome, Option<&str>),
    (landing, fp, cost): (Option<u64>, Option<&str>, u64),
) -> Result<()> {
    let mut steps = vec![];
    if bug.is_none() {
        steps.push(stage("hunt", "found", &[(ERGO, None, cost)]));
    } else {
        steps.push(stage("prove", "reproduced", &[(ERGO, None, cost)]));
        let mut vote = stage("judge", "approved", &[(KIMI, Some("approved"), cost)]);
        vote["meter"]["severity"] = json!(severity.unwrap_or("high"));
        steps.push(vote);
    }
    record(repo, id, 0, outcome, json!(steps))?;
    let sql = "UPDATE run SET record = json_set(record, '$.run.search', ?2,
        '$.run.hunt', ?3, '$.run.bug', ?4, '$.landed_under', ?5, '$.fingerprint', ?6)
        WHERE id = ?1";
    assert_eq!(repo.write(sql, (id, search, hunt, bug, landing, fp))?, 1);
    Ok(())
}

fn add_bug(repo: &Repo, case: Sample, title: &str, same: &str, done: bool) -> Result<u64> {
    let mut bug = resume::found(case, None)?;
    bug.target = Some(case.path.into());
    bug.claim.as_mut().context("claim")?.title = title.into();
    let id = repo.add_row(&bug.draft())?;
    let (state, outcome) = if done {
        ("done", Some("landed"))
    } else {
        ("waiting", None)
    };
    let sql = "UPDATE line SET state = ?2, outcome = ?3, same = ?4 WHERE id = ?1";
    assert_eq!(repo.write(sql, (id, state, outcome, same))?, 1);
    Ok(id)
}

fn seed_comeback(repo: &Repo, case: Sample, now: u64) -> Result<()> {
    let b1 = add_bug(repo, case, "back a", "s6", true)?;
    let b2 = add_bug(repo, case, "back b", "s7", true)?;
    let fp = format!("{:064x}", 777u64);
    seed_run(
        repo,
        (40, 40, None),
        (Some("map"), Outcome::Written, None),
        (None, None, 100),
    )?;
    seed_run(
        repo,
        (41, 40, Some(b1)),
        (None, Outcome::Landed, Some("high")),
        (None, Some(&fp), 50),
    )?;
    let early = "UPDATE run SET record = json_set(record, '$.started_ms', ?1,
        '$.finished_ms', ?1 + 1) WHERE id = 41";
    assert_eq!(repo.write(early, [now - 500])?, 1);
    let first = portion(repo, now)?.own.serious;
    seed_run(
        repo,
        (42, 42, Some(b2)),
        (None, Outcome::Landed, Some("high")),
        (None, Some(&fp), 50),
    )?;
    let late = "UPDATE run SET record = json_set(record, '$.started_ms', ?1,
        '$.finished_ms', ?1 + 1) WHERE id = 42";
    assert_eq!(repo.write(late, [now - 100])?, 1);
    let after = portion(repo, now)?.own.serious;
    assert!(after < first, "comeback kept credit: {after} >= {first}");
    Ok(())
}

fn check_shuffled(case: Sample, now: u64) -> Result<()> {
    for (first_search, second_search) in [(Some("map"), None), (None, Some("map"))] {
        let mut results = vec![];
        for fixes in [(25, 23), (23, 25)] {
            let dir = tempdir()?;
            let repo = init(dir.path(), case)?;
            charge(&repo, 1, now - 1000, POOL_MILLI, "dry")?;
            let pairs = [
                (20, fixes.0, first_search, "a"),
                (22, fixes.1, second_search, "b"),
            ];
            for (hunt, fix, search, name) in pairs {
                let bug = add_bug(&repo, case, name, name, true)?;
                let map = (search, Outcome::Written, None);
                seed_run(&repo, (hunt, hunt, None), map, (None, None, 100))?;
                let land = (None, Outcome::Landed, Some("high"));
                seed_run(
                    &repo,
                    (fix, hunt, Some(bug)),
                    land,
                    (Some(99), Some(name), 50),
                )?;
            }
            let earned = portion(&repo, now)?;
            results.push((earned.own.serious, earned.ordinary.serious, earned.permille));
        }
        assert_eq!(results[0], results[1], "order changed credit");
        let (own, ordinary, _) = results[0];
        if first_search.is_some() {
            assert!(own > 0.5 && own <= 1.0 && ordinary == 0.0, "{results:?}");
        } else {
            assert!(
                own == 0.0 && ordinary > 0.5 && ordinary <= 1.0,
                "{results:?}"
            );
        }
    }
    Ok(())
}

fn check_dedup(repo: &Repo, case: Sample, now: u64) -> Result<()> {
    let b_pile_a = add_bug(repo, case, "pile a", "s3", true)?;
    let b_pile_b = add_bug(repo, case, "pile b", "s4", true)?;
    let b_dup_a = add_bug(repo, case, "dup a", "s5", true)?;
    let b_dup_b = add_bug(repo, case, "dup b", "s5", true)?;
    for (hunt, fix, bug, landing, fp) in [
        (20, 21, b_pile_a, Some(99), "f3"),
        (22, 23, b_pile_b, Some(99), "f4"),
    ] {
        let map = (Some("map"), Outcome::Written, None);
        seed_run(repo, (hunt, hunt, None), map, (None, None, 100))?;
        let land = (None, Outcome::Landed, Some("high"));
        seed_run(repo, (fix, hunt, Some(bug)), land, (landing, Some(fp), 50))?;
    }
    let piled = portion(repo, now)?;
    assert!(
        piled.own.serious > 0.5 && piled.own.serious <= 1.0,
        "{piled:?}"
    );
    for (hunt, fix, bug, fp) in [(30, 31, b_dup_a, "f5"), (32, 33, b_dup_b, "f6")] {
        let map = (Some("map"), Outcome::Written, None);
        seed_run(repo, (hunt, hunt, None), map, (None, None, 100))?;
        let land = (None, Outcome::Landed, Some("high"));
        seed_run(repo, (fix, hunt, Some(bug)), land, (None, Some(fp), 50))?;
    }
    let cross = portion(repo, now)?;
    assert!(
        cross.own.serious > 1.5 && cross.own.serious <= 2.0,
        "{cross:?}"
    );
    let b_reg = add_bug(repo, case, "regressed", "s8", true)?;
    let map = (Some("map"), Outcome::Written, None);
    seed_run(repo, (34, 34, None), map, (None, None, 100))?;
    let land = (None, Outcome::Landed, Some("high"));
    seed_run(repo, (35, 34, Some(b_reg)), land, (None, Some("f7"), 50))?;
    let with_reg = portion(repo, now)?;
    assert!(with_reg.own.serious > cross.own.serious);
    repo.feedback(35, symbiote_core::Feedback::Regressed)?;
    let regressed = portion(repo, now)?;
    assert!(regressed.own.serious < with_reg.own.serious);
    Ok(())
}

pub(super) fn credits() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let now = now_ms()?;
    charge(&repo, 1, now - 1000, POOL_MILLI, "dry")?;
    let b_ready = add_bug(&repo, case, "unlanded", "s1", false)?;
    let b_med = add_bug(&repo, case, "medium", "s2", true)?;
    let map = (Some("map"), Outcome::Written, None);
    seed_run(&repo, (10, 10, None), map, (None, None, 100))?;
    seed_run(
        &repo,
        (11, 10, Some(b_ready)),
        (None, Outcome::Ready, Some("critical")),
        (None, Some("f1"), 50),
    )?;
    seed_run(
        &repo,
        (12, 10, Some(b_med)),
        (None, Outcome::Landed, Some("medium")),
        (None, Some("f2"), 50),
    )?;
    let before = portion(&repo, now)?;
    assert_eq!(before.own.serious, 0.0);
    assert!(before.own.usd > 0.25);
    check_dedup(&repo, case, now)?;
    seed_comeback(&repo, case, now)?;
    check_shuffled(case, now)
}

pub(super) fn funded(repo: &Repo, held: &mut Held, crew: &Hunters) -> Result<Task> {
    let mut controller = Controller {
        repo,
        options: Options {
            grants: GRANTS,
            spent: &|at, runs| budget::spent(&repo.state_dir, &repo.project(), at, runs),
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
    charge(&repo, 1, now_ms()? - 1000, POOL_MILLI, "dry")?;
    charge(&repo, 2, now_ms()? - 900, 1, "landed")?;
    charge(&repo, 3, now_ms()? - 800, 1, "dry")?;
    charge(&repo, 4, now_ms()? - 700, 1, "landed")?;
    let sql = "UPDATE stage SET record = json_set(record, '$.meter.model', ?1,
        '$.meter.calls[0].model', ?1) WHERE run = 4 AND record ->> '$.action' = 'hunt'";
    assert_eq!(repo.write(sql, [DEEPSEEK])?, 1);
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
    assert!(strongest(MODELS, tier).contains(&crew.model.asked[0].model.as_str()));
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
    charge(&repo, 1, now_ms()? - 1000, POOL_MILLI, "dry")?;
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

pub(super) fn duplicate() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, POOL_MILLI, "dry")?;
    commit(&repo, &format!("other/{}", case.path), Some(case.source))?;
    let mut known = resume::found(case, None)?;
    known.target = Some(case.path.into());
    known.claim.as_mut().context("claim")?.probe = format!("{}\n", case.probe);
    let known_id = repo.add_row(&known.draft())?;
    let close = "UPDATE line SET state = 'done', outcome = 'rejected' WHERE id = ?1";
    assert_eq!(repo.write(close, [known_id])?, 1);
    let plan = repo.plan_for_target(repo.discover(None)?, case.runtime, case.path, None, None)?;
    let path = &plan.recipe.probe_path;
    let write = format!("cat >{path} <<'END'\n{}\nEND", case.probe);
    let run = plan.recipe.probe_command.join(" ");
    let answer = json!({"finding":{"title":"upper bound","kind":"bug","target":case.path,
        "severity":"critical"}});
    let asks = [json!({"command":write}), json!({"command":run}), answer];
    let mut crew = team(&asks, "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    let id = task.run;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Duplicate)
    );
    let saved = repo.inspect(id, false)?;
    assert_eq!(saved["run"]["search"], "map");
    assert_eq!(saved["stages"][0]["result"], "duplicate");
    assert_eq!(saved["stages"][0]["meter"]["reason"], "open_bug");
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 1);
    Ok(())
}

struct CapacityOnly {
    asked: Vec<String>,
}

impl Model for CapacityOnly {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        self.asked.push(input.profile.id.to_owned());
        Err(anyhow!("model_at_capacity").context(Fault::Capacity))
    }
}

fn check_downgrade(repo: &Repo, case: Sample) -> Result<()> {
    assert_eq!(strongest(MODELS, tier), vec![ERGO, GLM, KIMI]);
    assert_eq!(
        strongest(&[DEEPSEEK, INKLING], tier),
        vec![DEEPSEEK, INKLING]
    );
    let mut plan = repo.plan(repo.discover(None)?, case.runtime)?;
    plan.hunter_model = Some(ERGO.into());
    plan.basis = Some(Basis {
        request: json!({"map": repo.search_map(&plan)?}),
        ..Basis::default()
    });
    let snapshot = repo.snapshot(&plan)?;
    let mut workers = Team {
        model: CapacityOnly { asked: vec![] },
        sandbox: Disposable::new(case)?,
    };
    let mut excluded = Sheet::default();
    excluded.exclude_models.push(ERGO.into());
    let denied = workers.execute(&Step::Hunt, &plan, &snapshot, &mut excluded);
    assert!(denied.is_err(), "silent fallback when excluded");
    assert!(workers.model.asked.is_empty());
    let mut sheet = Sheet::default();
    let failed = workers.execute(&Step::Hunt, &plan, &snapshot, &mut sheet);
    assert!(failed.is_err(), "silent handover on capacity fault");
    assert!(!workers.model.asked.is_empty());
    assert!(
        workers.model.asked.iter().all(|id| id == ERGO),
        "{:?}",
        workers.model.asked
    );
    Ok(())
}

fn check_behind_bug(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let now = now_ms()?;
    charge(&repo, 1, now - 1000, POOL_MILLI, "dry")?;
    let make_update = |pkg: &str| -> Result<u64> {
        let mut bug = resume::found(case, None)?;
        bug.target = Some(case.manifest.into());
        bug.harm = Some(Severity::High);
        bug.update = Some(Box::new(symbiote_core::Update {
            ids: vec![pkg.into()],
            package: pkg.into(),
            from: "1.0.0".into(),
            to: "1.0.1".into(),
            lockfile: "bun.lock".into(),
            manifest: case.manifest.into(),
            section: "dependencies".into(),
            lock: "hash".into(),
        }));
        repo.add_row(&bug.draft())
    };
    let taken = make_update("pkg-a")?;
    let waiting = make_update("pkg-b")?;
    record(&repo, 50, 0, Outcome::Ready, json!([]))?;
    let open = "UPDATE run SET record = json_set(record, '$.outcome', json('null'),
        '$.finished_ms', json('null'), '$.run.bug', ?1) WHERE id = 50";
    assert_eq!(repo.write(open, [taken])?, 1);
    let hold = "UPDATE line SET state = 'taken', run = 50 WHERE id = ?1";
    assert_eq!(repo.write(hold, [taken])?, 1);
    let sleep = "INSERT INTO next (run, after_ms, record) VALUES (50, ?1, '{}')";
    assert_eq!(repo.write(sleep, [now + 60_000])?, 1);
    let offered = repo.offered(now)?;
    assert!(!offered.iter().any(|row| row.id == waiting));
    let crew = team(&[nothing()], "supported")?;
    let task = funded(&repo, &mut Held::new(), &crew)?;
    let run = repo.inspect(task.run, false)?;
    assert_eq!(
        run["run"]["search"], "map",
        "behind bug blocked hunt: {run}"
    );
    Ok(())
}

pub(super) fn guards() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, POOL_MILLI, "dry")?;
    check_downgrade(&repo, case)?;
    check_behind_bug(case)?;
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
    let mut held = Held::new();
    let active = funded(&repo, &mut held, &crew)?;
    assert_eq!(repo.inspect(active.run, false)?["run"]["search"], "map");
    let second = Controller {
        repo: &repo,
        options: Options {
            grants: GRANTS,
            spent: &|at, runs| budget::spent(&repo.state_dir, &repo.project(), at, runs),
            hunts: Hunts::Wait,
            ..options()
        },
        emit: &mut |_| {},
    }
    .pick(&mut held, crew.models())?;
    assert!(second.is_none_or(|t| {
        t.run != active.run
            && repo
                .inspect(t.run, false)
                .is_ok_and(|run| run["run"]["search"] != "map")
    }));
    let mut bug = resume::found(case, None)?;
    bug.target = Some(case.path.into());
    bug.harm = Some(Severity::High);
    repo.add_row(&bug.draft())?;
    let queued = funded(&repo, &mut Held::new(), &crew)?;
    let chosen = repo.inspect(queued.run, false)?;
    assert!(chosen["run"]["bug"].is_u64(), "preempted queued bug");
    Ok(())
}

pub(super) fn entrance(proves: bool) -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    charge(&repo, 1, now_ms()? - 1000, POOL_MILLI, "dry")?;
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
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Written)
    );
    assert_eq!(repo.hunts_today()?, 1);
    let first = &crew.model.asked[0];
    assert!(first.messages.contains("changes="), "no field map");
    assert_eq!(first.model, ERGO);
    let saved = repo.inspect(id, false)?;
    assert_eq!(saved["run"]["search"], "map");
    assert!(saved["run"]["bug"].is_null());
    assert_eq!(
        saved["stages"].as_array().context("missing stages")?.len(),
        1
    );
    assert_eq!(saved["stages"][0]["action"], "hunt");
    let non_hunt = "SELECT json_quote(count(*)) FROM stage JOIN run ON run.id = stage.run
        WHERE run.record ->> '$.run.search' = 'map' AND stage.record ->> '$.action' <> 'hunt'";
    assert_eq!(repo.read::<u64>(non_hunt, [])?, [0]);
    let rows = listed(&repo, Kind::Bug)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].parent, None);
    assert_eq!(rows[0].bug()?.hunt, Some(id));
    assert_eq!(rows[0].bug()?.finder.as_ref(), Some(&first.model));
    follow_up(dir.path(), case, &plan, (id, rows[0].id, proves), &mut crew)
}

fn follow_up(
    root: &Path,
    case: Sample,
    plan: &Plan,
    (id, bug_id, proves): (u64, u64, bool),
    crew: &mut Hunters,
) -> Result<()> {
    let mut held = Held::new();
    let repo = Repo::open(root)?;
    let mut other = resume::found(case, None)?;
    other.target = Some(format!("other/{}", case.path));
    other.harm = Some(Severity::High);
    repo.add_row(&other.draft())?;
    let proof = pick(&repo, &mut held, crew)?;
    let repair = proof.run;
    assert_ne!(repair, id);
    let begun = repo.inspect(repair, false)?;
    assert_eq!(begun["run"]["hunt"], id);
    assert_eq!(begun["run"]["bug"], bug_id, "critical proof waited");
    assert_eq!(repo.working()?[0].action, Action::Prove);
    let end = act(&repo, &mut held, proof, crew)?;
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 2);
    if !proves {
        assert_eq!(end, None);
        crew.model.hunts.push(nothing());
        let mend = pick(&repo, &mut held, crew)?;
        assert_eq!(mend.run, repair);
        assert_eq!(act(&repo, &mut held, mend, crew)?, Some(Outcome::NoFinding));
        return Ok(());
    }
    assert_eq!(end, None);
    let map = repo.search_map(plan)?;
    assert!(map.contains("critical/bug/open=1"), "{map}");
    assert!(!map.contains("upper bound"));
    held.clear();
    let judge = pick(&repo, &mut held, crew)?;
    assert_eq!(
        judge.run, repair,
        "a critical judgment waited behind a high proof"
    );
    assert_eq!(repo.working()?[0].action, Action::Judge);
    assert_eq!(finish(&repo, &mut held, judge, crew)?, Outcome::Ready);
    let writer = crew.model.asked.iter().find(|call| call.step == "repair");
    assert!(!writer.context("no writer")?.messages.contains("changes="));
    assert_eq!(portion(&repo, now_ms()?)?.own.serious, 0.0);
    landed(&repo, 0)?;
    credit(&repo, repair)
}

fn credit(repo: &Repo, id: u64) -> Result<()> {
    let now = now_ms()?;
    let money = portion(repo, now)?;
    assert!(money.own.serious > 0.0 && money.permille > SEED);
    repo.feedback(id, symbiote_core::Feedback::FalsePositive)?;
    assert_eq!(portion(repo, now)?.own.serious, 0.0);
    repo.feedback(id, symbiote_core::Feedback::Regressed)?;
    assert_eq!(portion(repo, now)?.own.serious, 0.0);
    repo.feedback(id, symbiote_core::Feedback::Useful)?;
    assert!(portion(repo, now)?.permille > SEED);
    Ok(())
}
