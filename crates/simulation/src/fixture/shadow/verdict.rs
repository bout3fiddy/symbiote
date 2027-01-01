use super::*;
use symbiote_core::pile::{Listed, Part};
use symbiote_core::request::{Charge, Listed as ListedBill};
use symbiote_core::schedule::{SHADOW_DRAIN_MS, SHADOW_WINDOW_MS, Slot};
use symbiote_core::{Change, Update};
use symbiote_engine::Bill;
use symbiote_engine::shadow::{
    BilledEvent, BilledItem, ReviewBill, ReviewedEvent, ReviewedSeat, SHADOW_BILLS_MAX,
    SHADOW_EVENT_BYTES_MAX, ShadowEvent,
};

static SPY: Spy = Spy::new("verdict");

pub(in crate::fixture) fn verdict() -> Result<()> {
    mixed_and_ambiguous_seats().context("mixed, unreal, parted, supplied")?;
    changed_identity_and_out_of_order().context("changed identity and late reply")?;
    missing_and_corrected_bills().context("missing, corrected, unknown bills")?;
    parted_bills_and_bounds().context("parted bills across restart and event bounds")?;
    drain_expiry_and_savings_sql().context("window drain expiry and savings SQL")
}

fn reviewed_ev(
    plan: &Plan,
    (run, verify_ms, review_ms): (u64, u64, u64),
    candidate: Candidate,
    seats: Vec<ReviewedSeat>,
    (review_duration_ms, review_nano_usd, bills): (u64, Option<u64>, Vec<ReviewBill>),
) -> ShadowEvent {
    assert!(run > 0 && verify_ms > 0 && review_ms > 0);
    assert!(!seats.is_empty());
    ShadowEvent::Reviewed(Box::new(ReviewedEvent {
        run,
        verify_ms,
        review_ms,
        base: plan.base.clone(),
        target: plan.target.clone(),
        runtime: plan.recipe.runtime,
        recipe: plan.recipe.clone(),
        candidate,
        seats,
        review_duration_ms,
        review_nano_usd,
        bills,
    }))
}

fn seat(
    member: u64,
    verdict: Option<&'static str>,
    reason: Option<&str>,
    ambiguity: Option<&'static str>,
) -> ReviewedSeat {
    assert!(member > 0);
    assert!(verdict.is_some() || ambiguity.is_some());
    ReviewedSeat {
        member,
        verdict,
        reason: reason.map(str::to_owned),
        ambiguity,
    }
}

fn send_pair(
    repo: &Repo,
    plan: &Plan,
    sender: &symbiote_engine::shadow::Sender,
    (v_ms, r_ms, cand): (u64, u64, Candidate),
    (seats, dur, usd): (Vec<ReviewedSeat>, u64, u64),
) {
    assert!(v_ms > 0 && r_ms > v_ms);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        repo,
        plan,
        (1, v_ms),
        cand.clone(),
    ))));
    sender.send(reviewed_ev(
        plan,
        (1, v_ms, r_ms),
        cand,
        seats,
        (dur, Some(usd), vec![]),
    ));
}

fn mixed_and_ambiguous_seats() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let b1 = add_bug_named(&repo, case.path, Runtime::Python, "bug one", case.probe)?;
    let probe2 = "from clamp import clamp\nassert clamp(14, 9) == 9\n";
    let b2 = add_bug_named(&repo, case.path, Runtime::Python, "bug two", probe2)?;
    let now = symbiote_engine::now_ms()?;
    seed_run_with_review(
        &repo,
        (1, b1, case.path),
        (now - 9000, "rejected", json!([])),
    )?;
    seed_run_with_review(
        &repo,
        (2, b2, case.path),
        (now - 9000, "rejected", json!([])),
    )?;
    let mut cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    cand.proof.rest.push(Listed {
        run: 2,
        target: case.path.into(),
        proof: cand.proof.clone(),
    });
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    send_pair(
        &repo,
        &plan,
        &sender,
        (now - 4000, now - 3000, cand.clone()),
        (
            vec![
                seat(1, Some("rejected"), Some("regression"), None),
                seat(2, Some("approved"), Some("supported"), None),
            ],
            4200,
            12_000_000,
        ),
    );
    send_pair(
        &repo,
        &plan,
        &sender,
        (now - 2000, now - 1000, cand),
        (
            vec![
                seat(1, None, None, Some("unreal")),
                seat(2, None, None, Some("parted")),
            ],
            3100,
            9_000_000,
        ),
    );
    obs.step(now - 500);
    assert_mixed_rows(&shadow_rows(&repo)?);
    Ok(())
}

fn assert_mixed_rows(rows: &[Value]) {
    assert_eq!(rows.len(), 4);
    assert_eq!(
        (&rows[0]["verdict"], &rows[0]["next_reason"]),
        (&json!("rejected"), &json!("regression"))
    );
    assert_eq!(
        (&rows[0]["review_duration_ms"], &rows[0]["review_nano_usd"]),
        (&json!(4200), &json!(12_000_000))
    );
    assert_eq!(
        (&rows[1]["verdict"], &rows[1]["next_reason"]),
        (&json!("approved"), &json!("supported"))
    );
    assert_eq!(
        (&rows[2]["verdict"], &rows[2]["ambiguity"]),
        (&Value::Null, &json!("unreal"))
    );
    assert_eq!(
        (&rows[3]["verdict"], &rows[3]["ambiguity"]),
        (&Value::Null, &json!("parted"))
    );
}

fn changed_identity_and_out_of_order() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 9000, "rejected", json!([])),
    )?;
    let cand_a = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    let cand_b = make_candidate(
        case.path,
        case.probe,
        whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?,
    );
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    sender.send(reviewed_ev(
        &plan,
        (1, now - 4000, now - 3000),
        cand_a.clone(),
        vec![seat(
            1,
            Some("approved"),
            Some("supported"),
            Some("supplied"),
        )],
        (1500, None, vec![]),
    ));
    obs.step(now - 3000);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 4000),
        cand_a.clone(),
    ))));
    obs.step(now - 2900);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 2000),
        cand_a,
    ))));
    sender.send(reviewed_ev(
        &plan,
        (1, now - 2000, now - 1000),
        cand_b,
        vec![seat(1, Some("rejected"), Some("wrong"), None)],
        (900, Some(5_000_000), vec![]),
    ));
    obs.step(now - 900);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["verdict"], json!("approved"));
    assert_eq!(rows[0]["ambiguity"], json!("supplied"));
    assert_eq!(rows[1]["verdict"], Value::Null);
    assert_eq!(rows[1]["ambiguity"], json!("identity_mismatch"));
    Ok(())
}

fn bill_for(id: u64, attempt: u64, charge: Charge) -> Bill {
    assert!(id > 0 && attempt > 0);
    Bill {
        id,
        run: 1,
        attempt,
        model: "m".into(),
        at_ms: attempt,
        ended_ms: attempt + 20,
        charge,
    }
}

fn listed_charge(at_ms: u64, nano_usd: u64) -> Charge {
    assert!(at_ms > 0 && nano_usd > 0);
    Charge::Listed(ListedBill {
        id: "r1".into(),
        start_ms: at_ms,
        end_ms: at_ms + 20,
        nano_usd,
    })
}

fn missing_and_corrected_bills() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    let review_ms = now - 3000;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (review_ms, "rejected", json!([])),
    )?;
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 4000),
        cand.clone(),
    ))));
    let bills = vec![
        ReviewBill {
            request: Some(100),
            exact_nano_usd: Some(4_000_000),
        },
        ReviewBill {
            request: Some(101),
            exact_nano_usd: None,
        },
    ];
    sender.send(reviewed_ev(
        &plan,
        (1, now - 4000, review_ms),
        cand,
        vec![seat(1, Some("rejected"), Some("regression"), None)],
        (2500, None, bills),
    ));
    obs.step(now - 2900);
    assert_eq!(shadow_rows(&repo)?[0]["review_nano_usd"], Value::Null);
    let observed = repo.with_shadow(sender.clone());
    let listed = bill_for(101, review_ms, listed_charge(review_ms, 6_500_000));
    assert_eq!(observed.enter(1, &[listed])?, vec![101]);
    obs.step(now - 2800);
    assert_eq!(shadow_rows(&repo)?[0]["review_nano_usd"], json!(10_500_000));
    let unknown = bill_for(102, review_ms, Charge::Unknown);
    assert_eq!(observed.enter(1, &[unknown])?, vec![102]);
    obs.step(now - 2700);
    assert_eq!(shadow_rows(&repo)?[0]["review_nano_usd"], Value::Null);
    drop(obs);
    let (sender2, mut obs2) = shadow_channel(repo.state_dir.clone());
    sender2.send(ShadowEvent::Billed(BilledEvent {
        run: 1,
        items: vec![BilledItem {
            id: 102,
            attempt: review_ms,
            exact_nano_usd: Some(9_000_000),
        }],
    }));
    obs2.step(now - 2600);
    assert_eq!(shadow_rows(&repo)?[0]["review_nano_usd"], Value::Null);
    Ok(())
}

fn parted_bills_and_bounds() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let b1 = add_bug_named(&repo, case.path, Runtime::Python, "p1", case.probe)?;
    let probe2 = "from clamp import clamp\nassert clamp(15, 9) == 9\n";
    let b2 = add_bug_named(&repo, case.path, Runtime::Python, "p2", probe2)?;
    let now = symbiote_engine::now_ms()?;
    let review_ms = now - 3000;
    for (run, bug) in [(1, b1), (2, b2)] {
        seed_run_with_review(
            &repo,
            (run, bug, case.path),
            (review_ms, "rejected", json!([])),
        )?;
    }
    let mut cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    cand.proof.rest.push(Listed {
        run: 2,
        target: case.path.into(),
        proof: cand.proof.clone(),
    });
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 4000),
        cand.clone(),
    ))));
    let bills = vec![
        ReviewBill {
            request: Some(200),
            exact_nano_usd: Some(4_000_000),
        },
        ReviewBill {
            request: Some(201),
            exact_nano_usd: None,
        },
    ];
    sender.send(reviewed_ev(
        &plan,
        (1, now - 4000, review_ms),
        cand.clone(),
        vec![
            seat(1, Some("rejected"), Some("regression"), None),
            seat(2, Some("rejected"), Some("regression"), None),
        ],
        (2500, None, bills),
    ));
    obs.step(now - 2900);
    drop(obs);
    let (sender2, mut obs2) = shadow_channel(repo.state_dir.clone());
    sender2.send(ShadowEvent::Billed(BilledEvent {
        run: 1,
        items: vec![BilledItem {
            id: 201,
            attempt: review_ms,
            exact_nano_usd: Some(6_000_000),
        }],
    }));
    obs2.step(now - 2800);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["review_nano_usd"], json!(10_000_000));
    assert_eq!(rows[1]["review_nano_usd"], json!(10_000_000));
    assert_event_bounds(&repo, &plan, cand.clone(), now);
    assert_pytest_discovery_bytes(case, cand, now)?;
    Ok(())
}

fn assert_pytest_discovery_bytes(case: Sample, cand: Candidate, now: u64) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(repo.root.join("pytest.ini"), "[pytest]\n")?;
    let deep = repo.root.join("a".repeat(80)).join("b".repeat(80));
    fs::create_dir_all(&deep)?;
    for i in 0..450u32 {
        fs::write(deep.join(format!("mod_{i:04}.py")), "X = 1\n")?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "many"])?;
    let found = repo.discover_base(repo.base()?, Some(Runtime::Python))?;
    let big_plan = repo.plan_for_target(found, Runtime::Python, case.path, None, None)?;
    assert!(big_plan.recipe.pytest_bytes() > SHADOW_EVENT_BYTES_MAX);
    let ev = ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &big_plan,
        (1, now - 30),
        cand,
    )));
    assert!(ev.estimated_bytes() > SHADOW_EVENT_BYTES_MAX);
    let (sender, _obs) = shadow_channel(repo.state_dir.clone());
    sender.send(ev);
    assert_eq!(sender.counters().take()[1], 1);
    Ok(())
}

fn assert_event_bounds(repo: &Repo, plan: &Plan, cand: Candidate, now: u64) {
    const { assert!(SHADOW_BILLS_MAX == 2048) };
    let mut part_cand = cand.clone();
    part_cand.edit.parts.push(Part {
        pieces: vec![0, 1],
        test: Some("x".repeat(SHADOW_EVENT_BYTES_MAX + 64)),
        invariant: None,
    });
    let ev_part = ShadowEvent::Verified(Box::new(verified_event(
        repo,
        plan,
        (1, now - 200),
        part_cand,
    )));
    assert!(ev_part.estimated_bytes() > SHADOW_EVENT_BYTES_MAX);
    let mut upd_cand = cand.clone();
    upd_cand.proof.update = Some(Box::new(Change {
        update: Update {
            ids: vec!["CVE-1".into()],
            package: "pkg".into(),
            from: "1.0".into(),
            to: "2.0".into(),
            lockfile: "lock".into(),
            manifest: "pkg.json".into(),
            section: "deps".into(),
            lock: "z".repeat(SHADOW_EVENT_BYTES_MAX + 64),
        },
        integrity: "sha".into(),
        published: "2026".into(),
        resolved: "https://example".into(),
    }));
    let ev_upd = ShadowEvent::Verified(Box::new(verified_event(
        repo,
        plan,
        (1, now - 100),
        upd_cand,
    )));
    assert!(ev_upd.estimated_bytes() > SHADOW_EVENT_BYTES_MAX);
    let many: Vec<ReviewBill> = (1..=300)
        .map(|id| ReviewBill {
            request: Some(id),
            exact_nano_usd: Some(1_000),
        })
        .collect();
    let ev_many = reviewed_ev(
        plan,
        (1, now - 50, now - 40),
        cand,
        vec![seat(1, Some("rejected"), Some("regression"), None)],
        (500, Some(300_000), many),
    );
    assert!(ev_many.estimated_bytes() < SHADOW_EVENT_BYTES_MAX);
}

fn seed_three_bugs_for_savings(repo: &Repo, case: Sample, now: u64) -> Result<()> {
    seed_check_spell(repo, now - 100, 4_000_000, Slot::Verify)?;
    for run in 1u64..=3 {
        let probe = format!(
            "from clamp import clamp\nassert clamp({}, 9) == 9\n",
            10 + run
        );
        let title = format!("bug {run} on {}", case.path);
        let bug = add_bug_named(repo, case.path, Runtime::Python, &title, &probe)?;
        seed_run_with_review(
            repo,
            (run, bug, case.path),
            (now - 9000 - run, "rejected", json!([])),
        )?;
        insert_replay_row(
            repo,
            (run, now - 9000 - run, 0, bug),
            (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
        )?;
    }
    assert_eq!(repo.last_run()?, 3);
    Ok(())
}

fn drain_expiry_and_savings_sql() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let now = symbiote_engine::now_ms()?;
    seed_three_bugs_for_savings(&repo, case, now)?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let bad = whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?;
    let fix = whole(&repo.root, case.fix())?;
    let c_rej = make_candidate(case.path, case.probe, bad.clone());
    let c_app = make_candidate(case.path, case.probe, fix);
    let c_exp = make_candidate(case.path, case.probe, bad);
    for (run, off, cand) in [(1, 5000, &c_rej), (2, 4500, &c_app), (3, 4000, &c_exp)] {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            &repo,
            &plan,
            (run, now - off),
            cand.clone(),
        ))));
    }
    obs.step(now - 3900);
    let home = SPY.reset(MODE_NORMAL);
    let signal = Arc::new(ShadowSignal::new());
    for _ in 0..2 {
        signal.publish(0, false);
        assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    }
    sender.send(reviewed_ev(
        &plan,
        (1, now - 5000, now - 2000),
        c_rej,
        vec![seat(1, Some("rejected"), Some("regression"), None)],
        (50_000, Some(25_000_000), vec![]),
    ));
    sender.send(reviewed_ev(
        &plan,
        (2, now - 4500, now - 1500),
        c_app,
        vec![seat(2, Some("approved"), Some("supported"), None)],
        (40_000, Some(20_000_000), vec![]),
    ));
    obs.step(now - 1000);
    assert!(repo.shadow_mark_running((3, now - 4000, 0), now - 900, &"a".repeat(64))?);
    repo.write(
        "UPDATE shadow_review SET why = 'timed_out' WHERE run = 3 AND verify_ms = ?1",
        [now - 4000],
    )?;
    obs.step(now + SHADOW_WINDOW_MS);
    assert!(window_rows(&repo)?[0]["closed_ms"].is_null());
    obs.step(now + SHADOW_DRAIN_MS + 1000);
    let windows = window_rows(&repo)?;
    assert!(windows[0]["closed_ms"].is_u64() && windows[0]["invalid"].is_null());
    assert_eq!(shadow_rows(&repo)?[2]["state"], json!("skipped"));
    assert_eq!(shadow_rows(&repo)?[2]["why"], json!("window_expired"));
    verify_analysis_sql(&repo)?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn verify_analysis_sql(repo: &Repo) -> Result<()> {
    let counts = repo.read::<[i64; 3]>(
        "WITH cohort AS (
             SELECT s.* FROM shadow_review s JOIN shadow_window w ON w.id=s.epoch
             WHERE w.closed_ms IS NOT NULL AND w.invalid IS NULL
               AND w.overflow+w.oversize+w.disconnected+w.lost=0
         ), valid AS (
             SELECT *,row_number() OVER(PARTITION BY run,review_ms,verdict ORDER BY seat) AS pick
             FROM cohort WHERE state='done' AND outcome IN ('pass','fail') AND ambiguity IS NULL
               AND at_ms<verify_ms AND verify_ms<review_ms
         )
         SELECT json_array(
             count(DISTINCT bug) FILTER(WHERE verdict='approved' AND pick=1),
             count(DISTINCT bug) FILTER(WHERE verdict='rejected'),
             (SELECT count(*) FROM shadow_review WHERE verdict='approved' AND outcome='fail')
         ) FROM valid",
        [],
    )?;
    assert_eq!(counts, vec![[1, 1, 0]]);
    let savings = repo.read::<Value>(
        "WITH cohort AS (
             SELECT s.* FROM shadow_review s JOIN shadow_window w ON w.id=s.epoch
             WHERE w.closed_ms IS NOT NULL AND w.invalid IS NULL
               AND w.overflow+w.oversize+w.disconnected+w.lost=0
         ), whole AS (
             SELECT run,review_ms,max(review_duration_ms) AS ms,
             CASE WHEN count(review_nano_usd)=count(*)
                   AND min(review_nano_usd)=max(review_nano_usd)
             THEN max(review_nano_usd) END AS cost
             FROM cohort WHERE review_ms IS NOT NULL GROUP BY run,review_ms
             HAVING count(*)=max(width) AND min(width)=max(width)
               AND count(DISTINCT seat)=max(width)
               AND count(DISTINCT bug)=max(width) AND count(DISTINCT verify_ms)=1
               AND count(DISTINCT candidate_sha)=1
               AND count(review_duration_ms)=max(width)
               AND count(*) FILTER(WHERE verdict='rejected' AND state='done'
                   AND outcome='fail' AND ambiguity IS NULL
                   AND at_ms<verify_ms AND verify_ms<review_ms)=count(*)
         ), delay AS (SELECT coalesce(sum(duration_ms),0) AS ms FROM cohort)
         SELECT json_object(
             'batches', count(*), 'gross_ms', coalesce(sum(ms),0),
             'delay_ms', (SELECT ms FROM delay),
             'net_ms', coalesce(sum(ms),0)-(SELECT ms FROM delay),
             'gross_nano_usd', sum(cost), 'unpriced', count(*)-count(cost)
         ) FROM whole",
        [],
    )?;
    let row = &savings[0];
    assert_eq!(row["batches"], json!(1));
    assert_eq!(row["gross_ms"], json!(50_000));
    let delay_ms = row["delay_ms"].as_i64().context("delay_ms")?;
    assert!(delay_ms > 0 && row["net_ms"] == json!(50_000 - delay_ms));
    assert_eq!(row["gross_nano_usd"], json!(25_000_000));
    assert_eq!(row["unpriced"], json!(0));
    Ok(())
}
