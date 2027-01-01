use super::*;
use symbiote_core::pile::Listed;
use symbiote_core::schedule::Slot;
use symbiote_engine::shadow::ShadowEvent;

const HELPER_CODE: &str = "def bonus(x):\n    return x + 2\n";
const HELPER_PROBE: &str = "from other.helper import bonus\nassert bonus(3) == 4\n";
const HELPER_REPLAY_TEST: &str =
    "from other.helper import bonus\nactual = bonus(10)\nassert actual == 11, f'{actual} != 11'\n";

static SPY: Spy = Spy::new("source");

pub(in crate::fixture) fn source() -> Result<()> {
    erased_draft_and_pass_fail().context("erased draft join")?;
    no_fallback_to_older_refusal().context("immediate rejection only")?;
    copied_attempt_dedup().context("copied attempt deduplication")?;
    duplicate_timestamp_ambiguous().context("duplicate timestamp ambiguity")?;
    regrouped_seat_different_target().context("regrouped seat different target")
}

fn erased_draft_and_pass_fail() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 2_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
    )?;
    let (observed, mut obs) = setup_observer(&repo);
    seed_run_with_review(
        &repo,
        (2, bug_id, case.path),
        (now - 10_000, "approved", json!([])),
    )?;
    let broken_edit = whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?;
    let cand_fail = make_candidate(case.path, case.probe, broken_edit);
    let ev1 = verified_event(&observed, &plan, (2, now - 2000), cand_fail);
    obs.step(now - 2000);
    observed.with_shadow(shadow_channel(repo.state_dir.clone()).0);
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    obs.step(now - 2000);
    sender.send(ShadowEvent::Verified(Box::new(ev1)));
    obs.step(now - 1900);
    let home = SPY.reset(MODE_NORMAL);
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(0, false);
    let heard = run_one_shadow(&SPY, &repo, &signal)?;
    assert_eq!(heard, ShadowHeard::Done);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], json!("done"));
    assert_eq!(rows[0]["outcome"], json!("fail"));
    assert_eq!(rows[0]["prior_run"], json!(1));
    assert_eq!(rows[0]["at_ms"], json!(now - 5000));
    assert_eq!(rows[0]["reason"], json!("regression"));
    assert!(rows[0]["test_sha"].as_str().is_some_and(|s| s.len() == 64));
    let fixed_edit = whole(&repo.root, case.fix())?;
    let cand_pass = make_candidate(case.path, case.probe, fixed_edit);
    let ev2 = verified_event(&repo, &plan, (2, now - 1000), cand_pass);
    sender.send(ShadowEvent::Verified(Box::new(ev2)));
    obs.step(now - 900);
    signal.publish(0, false);
    let heard = run_one_shadow(&SPY, &repo, &signal)?;
    assert_eq!(heard, ShadowHeard::Done);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["state"], json!("done"));
    assert_eq!(rows[1]["outcome"], json!("pass"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn no_fallback_to_older_refusal() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 8000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, now - 8000, 0, bug_id),
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
    )?;
    seed_run_with_review(
        &repo,
        (2, bug_id, case.path),
        (now - 4000, "approved", json!([])),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (2, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["why"], json!("prior_not_rejected"));
    assert!(rows[0]["prior_run"].is_null());
    Ok(())
}

fn copied_attempt_dedup() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    let review_ms = now - 6000;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (review_ms, "rejected", json!([])),
    )?;
    let departed = json!([{"lead": 1, "bugs": [bug_id], "pile": null, "step": "review",
                           "at": review_ms, "reason": "rejected"}]);
    seed_run_with_review(
        &repo,
        (2, bug_id, case.path),
        (review_ms, "rejected", departed),
    )?;
    repo.write(
        "INSERT INTO attempt (run, nr, record) SELECT run, 0, record FROM stage WHERE run = 1",
        [],
    )?;
    insert_replay_row(
        &repo,
        (1, review_ms, 0, bug_id),
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (2, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], json!("queued"));
    assert_eq!(rows[0]["prior_run"], json!(1));
    assert_eq!(rows[0]["at_ms"], json!(review_ms));
    Ok(())
}

fn duplicate_timestamp_ambiguous() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    let same_ms = now - 5000;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (same_ms, "rejected", json!([])),
    )?;
    seed_run_with_review(
        &repo,
        (2, bug_id, case.path),
        (same_ms, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, same_ms, 0, bug_id),
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (2, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["why"], json!("ambiguous_prior_review"));
    assert!(rows[0]["prior_run"].is_null());
    Ok(())
}

fn regrouped_candidate(repo: &Repo, case: Sample) -> Result<Candidate> {
    let combined_edit = whole(
        &repo.root,
        edits(&[
            [case.path, "max(n, limit)", "min(n, limit)"],
            ["other/helper.py", "x + 2", "x + 3"],
        ]),
    )?;
    let mut cand = make_candidate(case.path, case.probe, combined_edit);
    cand.proof.rest.push(Listed {
        run: 2,
        target: "other/helper.py".into(),
        proof: Proof {
            claim: Claim {
                title: "helper off by one".into(),
                probe: HELPER_PROBE.into(),
                severity: Some(Severity::Medium),
                ..Claim::default()
            },
            failure: "AssertionError: 5 != 4".into(),
            judge_reasons: vec![],
            ways: vec![],
            update: None,
            rest: vec![],
        },
    });
    assert_eq!(cand.proof.rest.len(), 1);
    Ok(cand)
}

fn regrouped_seat_different_target() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    fs::create_dir_all(dir.path().join("other"))?;
    fs::write(dir.path().join("other/__init__.py"), "")?;
    fs::write(dir.path().join("other/helper.py"), HELPER_CODE)?;
    repo.git(&["add", "other/__init__.py", "other/helper.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "helper"])?;
    let plan = idle::prepare(&repo)?;
    let bug_lead = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let bug_member = add_bug(&repo, "other/helper.py", Runtime::Python, HELPER_PROBE)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 2_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_lead, case.path),
        (now - 9000, "approved", json!([])),
    )?;
    seed_run_with_review(
        &repo,
        (2, bug_member, "other/helper.py"),
        (now - 5000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (2, now - 5000, 0, bug_member),
        (
            "other/helper.py",
            "incomplete",
            Some(HELPER_REPLAY_TEST),
            None,
        ),
    )?;
    let cand = regrouped_candidate(&repo, case)?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let home = SPY.reset(MODE_NORMAL);
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[1]["target"], json!(case.path));
    assert_eq!(rows[1]["replay_target"], json!("other/helper.py"));
    assert_ne!(rows[1]["recipe_sha"], rows[1]["replay_recipe_sha"]);
    assert_eq!(rows[1]["state"], json!("done"));
    assert_eq!(rows[1]["outcome"], json!("fail"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}
