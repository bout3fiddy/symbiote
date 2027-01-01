use super::panel::{assigned_bugs, begun, install_panel_project, listed_as, ranked};
use super::*;
use symbiote_core::Severity;
use symbiote_engine::BudgetStop;
use symbiote_providers::catalog::{ERGO, GLM, MODELS};
use symbiote_providers::sandbox::Local;

const RULE_UNASSIGNED: &str = "A regression caused only by an unassigned part \
    is no reason to refuse; that part may not land.";
const PAIR_SOURCE: &str = "export const one = 1\n\
    export const a = 0\nexport const b = 0\nexport const c = 0\nexport const d = 0\n\
    export const e = 0\nexport const f = 0\nexport const g = 0\nexport const h = 0\n\
    export const two = 2\n";

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    install_panel_project(dir.path())?;
    let repo = fixture_repo(dir.path())?;
    let mut plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/server/a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    plan.lens = symbiote_core::Lens::Break;
    let snap = repo.snapshot(&plan)?;

    mixed_and_standings().context("mixed_and_standings")?;
    both_vetoed(&mut plan, &snap).context("both_vetoed")?;
    all_outcomes(&mut plan, &snap).context("all_outcomes")?;
    noncontiguous_test_and_ratings(&repo, &mut plan, &snap)
        .context("noncontiguous_test_and_ratings")?;
    silent_scoped_seat(0).context("silent_scoped_seat(0)")?;
    silent_scoped_seat(1).context("silent_scoped_seat(1)")?;
    resumed_masked_seat(&repo, &mut plan, &snap, false).context("resumed_masked_seat(false)")?;
    resumed_masked_seat(&repo, &mut plan, &snap, true).context("resumed_masked_seat(true)")
}

fn pair_repo(root: &Path) -> Result<Repo> {
    let case = Sample {
        source: PAIR_SOURCE,
        ..sample(Runtime::Bun)
    };
    let repo = init(root, case)?;
    for title in ["one", "two"] {
        let probe = format!(
            "import {{ test, expect }} from 'bun:test'\n\
             import {{ {title} }} from './range'\n\
             test('{title}', () => expect({title}).toBe(10))\n"
        );
        let claim = symbiote_core::Claim {
            title: title.into(),
            probe,
            severity: Some(Severity::High),
            ..Default::default()
        };
        let bug = Bug {
            target: Some("range.ts".into()),
            runtime: Some(Runtime::Bun),
            claim: Some(claim),
            ..Bug::default()
        };
        repo.add_row(&Draft {
            added_by: MODELS[0].into(),
            ..bug.draft()
        })?;
    }
    assert_eq!(open_bugs(&repo, false)?.len(), 2);
    Ok(repo)
}

fn prove_pair(repo: &Repo, team: &mut impl Workers) -> Result<()> {
    let mut held = Held::new();
    let mut controller = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let sql = "SELECT json_quote(run) FROM line WHERE kind = 'proof' AND state = 'waiting'
        AND body -> '$.step.repair' IS NOT NULL ORDER BY run";
    for _ in 0..STEPS_MAX {
        let ready = repo.read::<u64>(sql, [])?;
        if ready.len() == 2 {
            assert_eq!(ready.len(), 2);
            return Ok(());
        }
        held.extend(ready.into_iter().map(|run| (run, None)));
        let task = controller
            .pick(&mut held, MODELS)?
            .context("no proof task")?;
        let id = task.run;
        if let ControlFlow::Continue(round) = controller.work(task, team)? {
            held.insert(id, Some(round));
        }
    }
    bail!("did not prove both bugs")
}

struct PairModel {
    vetoed: usize,
    silent_second: bool,
    reject_excluded: bool,
    second_calls: Vec<(String, Vec<usize>, bool)>,
    first_voter: Option<String>,
    second_voter: Option<String>,
}

impl PairModel {
    fn new(vetoed: usize, silent_second: bool, reject_excluded: bool) -> Self {
        assert!(vetoed < 2);
        Self {
            vetoed,
            silent_second,
            reject_excluded,
            second_calls: vec![],
            first_voter: None,
            second_voter: None,
        }
    }

    fn review_reply(&mut self, voter: &str, request: &Value) -> Result<Value> {
        let stage: Value = serde_json::from_str(stage_text(request))?;
        let prompt = stage["instructions"].as_str().context("missing prompt")?;
        let is_changes = prompt.contains("Compare the whole patch");
        let due = assigned_bugs(prompt, 2);
        if self.first_voter.is_none() {
            self.first_voter = Some(voter.to_owned());
        }
        let is_first = self.first_voter.as_deref() == Some(voter);
        if !is_first && self.second_voter.is_none() {
            self.second_voter = Some(voter.to_owned());
        }
        let is_second = self.second_voter.as_deref() == Some(voter);
        if is_second {
            let full_diff = request.to_string().contains("export const one = 10")
                && request.to_string().contains("export const two = 10");
            assert!(prompt.contains(RULE_UNASSIGNED));
            self.second_calls
                .push((voter.to_owned(), due.clone(), full_diff));
            ensure!(!self.silent_second, "Boundless HTTP 502");
            if self.reject_excluded && !is_changes {
                self.reject_excluded = false;
                return Ok(json!({
                    "bugs": [{"nr": self.vetoed, "approve": true, "reason": "supported"}]
                }));
            }
        }
        let yes = json!({"approve": true, "reason": "supported", "summary": "ok"});
        if is_changes {
            if is_first {
                return Ok(json!({
                    "approve": false,
                    "reason": "regression",
                    "summary": "seat1 broke excluded bug",
                    "bugs": [self.vetoed],
                    "severity": ["high", "high"]
                }));
            }
            let grades = vec!["high"; due.len()];
            return Ok(json!({
                "approve": true,
                "reason": "supported",
                "summary": "ok",
                "bugs": [],
                "severity": grades
            }));
        }
        let bugs: Vec<_> = due
            .iter()
            .map(|&nr| json!({"nr": nr, "approve": true, "reason": "supported", "summary": "ok"}))
            .collect();
        Ok(json!({"bugs": bugs, "summary": yes["summary"]}))
    }
}

impl Model for PairModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let usage = json!({"input_tokens": 10, "output_tokens": 5});
            let payload = merge_payload(&request)?;
            let prompt = payload["instructions"].as_str().unwrap_or_default();
            if prompt.contains("SKEPTICAL REFUTATION") {
                return Ok(metered_response(
                    json!({"approve": true, "reason": "supported", "summary": "real"}),
                    usage,
                ));
            }
            if payload["evidence"]["bugs"].is_array() {
                let draft = json!({
                    "edits": [
                        {"path": "range.ts", "before": "export const one = 1",
                         "after": "export const one = 10"},
                        {"path": "range.ts", "before": "export const two = 2",
                         "after": "export const two = 10"}
                    ],
                    "bugs": [
                        {"bug": 0, "pieces": [0], "invariant": "one is 10"},
                        {"bug": 1, "pieces": [1], "invariant": "two is 10"}
                    ]
                });
                return Ok(metered_response(draft, usage));
            }
            let vote = self.review_reply(&voter, &request)?;
            Ok(metered_response(vote, usage))
        })
    }
}

fn review_row(repo: &Repo, voter: &str) -> Result<Option<(f64, f64)>> {
    let plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "range.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    assert!(!voter.is_empty());
    let row = plan
        .standings
        .rows()
        .find(|(job, model, ..)| *job == Action::Review && *model == voter);
    Ok(row.map(|(_, _, tally, _)| (tally.silent, tally.open)))
}

fn mixed_and_standings() -> Result<()> {
    let dir = tempdir()?;
    let repo = pair_repo(dir.path())?;
    let mut team = Team {
        model: PairModel::new(0, false, true),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    prove_pair(&repo, &mut team)?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team)?.context("no mixed review")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(
        !team.model.reject_excluded,
        "excluded number was not retried"
    );
    let seat2 = team.model.second_voter.clone().context("no second seat")?;
    assert_eq!(team.model.second_calls.len(), 3);
    assert!(
        team.model
            .second_calls
            .iter()
            .all(|(_, due, full)| due == &[1] && *full)
    );
    let sql = "SELECT json_array(run.record ->> '$.title', stage.record ->> '$.result',
            stage.record ->> '$.meter.reason')
        FROM stage JOIN run ON run.id = stage.run
        WHERE stage.record ->> '$.action' = 'review' ORDER BY run.id";
    let results = repo.read::<(String, String, String)>(sql, [])?;
    assert_eq!(
        results,
        [
            ("one".into(), "rejected".into(), "regression".into()),
            ("two".into(), "approved".into(), "supported".into()),
        ]
    );
    let votes_sql = "SELECT json_group_array(value ->> '$.reason')
        FROM stage JOIN run ON run.id = stage.run, json_each(stage.record, '$.meter.calls')
        WHERE stage.record ->> '$.action' = 'review' AND run.record ->> '$.title' = ?1
            AND value ->> '$.model' = ?2 AND value ->> '$.reason' IS NOT NULL";
    assert_eq!(
        repo.read::<Vec<String>>(votes_sql, ("one", &seat2))?[0],
        ["not_asked"]
    );
    assert_eq!(
        repo.read::<Vec<String>>(votes_sql, ("two", &seat2))?[0],
        ["approved"]
    );
    let del =
        "DELETE FROM stage WHERE run = (SELECT id FROM run WHERE record ->> '$.title' = 'two')
        AND record ->> '$.action' = 'review'";
    assert_eq!(repo.write(del, [])?, 1);
    let (silent, open) = review_row(&repo, &seat2)?.unwrap_or((0.0, 0.0));
    assert_eq!((silent, open), (0.0, 0.0), "seat2 graded on excluded bug A");
    Ok(())
}

fn silent_scoped_seat(vetoed: usize) -> Result<()> {
    assert!(vetoed < 2);
    let dir = tempdir()?;
    let repo = pair_repo(dir.path())?;
    let mut team = Team {
        model: PairModel::new(vetoed, true, false),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    prove_pair(&repo, &mut team)?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team)?.context("no silent review")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let seat2 = team.model.second_voter.clone().context("no second seat")?;
    let assigned = 1 - vetoed;
    assert_eq!(team.model.second_calls.len(), 2);
    assert!(
        team.model
            .second_calls
            .iter()
            .all(|(_, due, _)| due == &[assigned])
    );
    let excluded_title = ["one", "two"][vetoed];
    let assigned_title = ["one", "two"][assigned];
    let votes_sql = "SELECT json_group_array(value ->> '$.reason')
        FROM stage JOIN run ON run.id = stage.run, json_each(stage.record, '$.meter.calls')
        WHERE stage.record ->> '$.action' = 'review' AND run.record ->> '$.title' = ?1
            AND value ->> '$.model' = ?2 AND value ->> '$.reason' IS NOT NULL";
    let excl_reasons = &repo.read::<Vec<String>>(votes_sql, (excluded_title, &seat2))?[0];
    assert!(
        excl_reasons.iter().any(|r| r == "not_asked"),
        "{excl_reasons:?}"
    );
    let asgn_reasons = &repo.read::<Vec<String>>(votes_sql, (assigned_title, &seat2))?[0];
    assert!(
        asgn_reasons.iter().all(|r| r != "not_asked"),
        "{asgn_reasons:?}"
    );
    if vetoed == 0 {
        assert!(
            asgn_reasons.iter().any(|r| r == "invalid_vote"),
            "{asgn_reasons:?}"
        );
    }
    let (silent_both, open_both) = review_row(&repo, &seat2)?.context("missing seat2 row")?;
    assert!(
        open_both > 0.0 && silent_both == 0.0,
        "assigned bug missed penalty"
    );
    let del = "DELETE FROM stage WHERE run = (SELECT id FROM run WHERE record ->> '$.title' = ?1)
        AND record ->> '$.action' = 'review'";
    assert_eq!(repo.write(del, [assigned_title])?, 1);
    let (silent_excl, open_excl) = review_row(&repo, &seat2)?.unwrap_or((0.0, 0.0));
    assert_eq!(
        (silent_excl, open_excl),
        (0.0, 0.0),
        "excluded bug incurred penalty"
    );
    Ok(())
}

struct OutcomeModel {
    mode: &'static str,
    calls: Vec<(String, Vec<usize>, bool)>,
}

impl OutcomeModel {
    fn new(mode: &'static str) -> Self {
        assert!(!mode.is_empty());
        Self {
            mode,
            calls: vec![],
        }
    }
}

impl Model for OutcomeModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let usage = json!({"input_tokens": 10, "output_tokens": 5});
            let stage: Value = serde_json::from_str(stage_text(&request))?;
            let prompt = stage["instructions"].as_str().context("missing prompt")?;
            let is_changes = prompt.contains("Compare the whole patch");
            let is_scoped = prompt.contains("ASSIGNED BUGS ONLY");
            let total = 1 + stage["evidence"]["proof"]["rest"]
                .as_array()
                .map_or(0, Vec::len);
            let due = assigned_bugs(prompt, total);
            self.calls.push((voter.clone(), due.clone(), is_scoped));
            let way = json!([{"way": "route", "where": "a.ts:1", "closed": false}]);
            let first = self.calls[0].0.clone();
            let is_first = voter == first;
            let vote = match (self.mode, is_first, is_changes) {
                ("both_veto", true, true) => json!({
                    "approve": false, "reason": "regression", "summary": "A regressed",
                    "bugs": [0], "severity": ["high", "high"]
                }),
                ("both_veto", false, false) => json!({
                    "bugs": [{"nr": 1, "approve": false, "reason": "incomplete",
                              "summary": "B incomplete", "ways": way, "severity": "high"}]
                }),
                ("all_veto", true, true) => json!({
                    "approve": false, "reason": "regression", "summary": "both regressed",
                    "bugs": [0, 1], "severity": ["high", "high"]
                }),
                ("veto_rider", true, true) => json!({
                    "approve": false, "reason": "regression", "summary": "B regressed",
                    "bugs": [1], "severity": ["high", "high"]
                }),
                ("ambiguous", true, false) => json!({
                    "bugs": [
                        {"nr": 0, "approve": false, "reason": "ambiguous", "summary": "unsure A"},
                        {"nr": 1, "approve": true, "reason": "supported", "summary": "ok"}
                    ]
                }),
                (_, _, true) => json!({
                    "approve": true, "reason": "supported", "summary": "ok",
                    "bugs": [], "severity": vec!["high"; due.len()]
                }),
                (_, _, false) => {
                    let bugs: Vec<_> = due
                        .iter()
                        .map(|&nr| {
                            json!({"nr": nr, "approve": true, "reason": "supported",
                                          "summary": "ok", "severity": "high"})
                        })
                        .collect();
                    json!({"bugs": bugs})
                }
            };
            Ok(metered_response(vote, usage))
        })
    }
}

fn both_vetoed(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let review = listed_as(plan, snap, 2)?;
    for reverse in [false, true] {
        plan.standings = Default::default();
        if reverse {
            ranked(plan, [ERGO, GLM]);
        }
        let first = if reverse { GLM } else { ERGO };
        let second = if reverse { ERGO } else { GLM };
        let mut team = Team {
            model: OutcomeModel::new("both_veto"),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut sheet = Sheet::default();
        assert!(team.execute(&review, plan, snap, &mut sheet)? == Reply::Review(false));
        assert_eq!(team.model.calls.len(), 4);
        assert_eq!(
            (&*team.model.calls[0].0, &*team.model.calls[2].0),
            (first, second)
        );
        assert!(
            team.model.calls[2..]
                .iter()
                .all(|(_, due, s)| due == &[1] && *s)
        );
        assert_eq!(
            sheet.reasons,
            [Some("regression".into()), Some("incomplete".into())]
        );
        assert_eq!(
            sheet.refused,
            [
                (0, first.into(), "A regressed".into()),
                (1, second.into(), "B incomplete".into())
            ]
        );
        let mut team = Team {
            model: OutcomeModel::new("veto_rider"),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut sheet = Sheet::default();
        assert!(
            team.execute(&review, plan, snap, &mut sheet)?
                == Reply::Parted {
                    refused: vec![1],
                    fits: false
                }
        );
        assert_eq!(team.model.calls.len(), 4);
        assert!(
            team.model.calls[2..]
                .iter()
                .all(|(_, due, s)| due == &[0] && *s)
        );
    }
    Ok(())
}

fn all_outcomes(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let review = listed_as(plan, snap, 2)?;
    let mut team = Team {
        model: OutcomeModel::new("all_ok"),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = Sheet::default();
    assert!(team.execute(&review, plan, snap, &mut sheet)? == Reply::Review(true));
    assert_eq!(team.model.calls.len(), 4);
    assert!(
        team.model
            .calls
            .iter()
            .all(|(_, due, s)| due == &[0, 1] && !*s)
    );

    let mut team = Team {
        model: OutcomeModel::new("all_veto"),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = Sheet::default();
    assert!(team.execute(&review, plan, snap, &mut sheet)? == Reply::Review(false));
    assert_eq!(team.model.calls.len(), 2);
    assert_eq!(sheet.refused.len(), 2);

    let mut team = Team {
        model: OutcomeModel::new("ambiguous"),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = Sheet::default();
    assert!(team.execute(&review, plan, snap, &mut sheet)? == Reply::Review(true));
    assert_eq!(team.model.calls.len(), 5);
    assert!(
        team.model
            .calls
            .iter()
            .all(|(_, due, s)| due == &[0, 1] && !*s)
    );
    Ok(())
}

struct NoncontigModel {
    probe: String,
    wrote: bool,
    second_due: Vec<Vec<usize>>,
}

impl Model for NoncontigModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let usage = json!({"input_tokens": 10, "output_tokens": 5});
            let stage: Value = serde_json::from_str(stage_text(&request))?;
            let prompt = stage["instructions"].as_str().context("missing prompt")?;
            let is_changes = prompt.contains("Compare the whole patch");
            let due = assigned_bugs(prompt, 3);
            if voter == ERGO {
                if is_changes {
                    return Ok(metered_response(
                        json!({"approve": true, "reason": "supported", "summary": "ok",
                               "bugs": [], "severity": ["low", "medium", "high"]}),
                        usage,
                    ));
                }
                let way = json!([{"way": "open1", "where": "a.ts:1", "closed": false}]);
                return Ok(metered_response(
                    json!({"bugs": [
                        {"nr": 0, "approve": true, "reason": "supported", "summary": "ok",
                         "severity": "low"},
                        {"nr": 1, "approve": false, "reason": "incomplete",
                         "summary": "bug1 open", "ways": way, "severity": "medium"},
                        {"nr": 2, "approve": true, "reason": "supported", "summary": "ok",
                         "severity": "high"}
                    ]}),
                    usage,
                ));
            }
            self.second_due.push(due.clone());
            if is_changes && !self.wrote {
                self.wrote = true;
                let cmd = format!(
                    "cat <<'EOF' >{}.review.2\ntest('b2', () => {{}})\nEOF",
                    self.probe
                );
                return Ok(metered_response(json!({"command": cmd}), usage));
            }
            if is_changes {
                return Ok(metered_response(
                    json!({"approve": false, "reason": "regression", "summary": "bug2 regressed",
                           "bugs": [2], "severity": ["low", "critical"]}),
                    usage,
                ));
            }
            Ok(metered_response(
                json!({"bugs": [
                    {"nr": 0, "approve": true, "reason": "supported", "summary": "ok",
                     "severity": "low"},
                    {"nr": 2, "approve": true, "reason": "supported", "summary": "ok",
                     "severity": "critical"}
                ]}),
                usage,
            ))
        })
    }
}

fn noncontiguous_test_and_ratings(repo: &Repo, plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    plan.standings = Default::default();
    let mut review = listed_as(plan, snap, 3)?;
    if let Step::Review(fix) = &mut review {
        let probe = "import { test } from 'bun:test'\ntest('p', () => {})\n";
        fix.proof.claim.probe = probe.into();
        for peer in &mut fix.proof.rest {
            peer.proof.claim.probe = probe.into();
        }
    }
    let origin = begun(repo, 91)?;
    let mut team = Team {
        model: NoncontigModel {
            probe: snap.probe_path.clone(),
            wrote: false,
            second_due: vec![],
        },
        sandbox: Local(&FOLDERS, || false),
    };
    let mut sheet = Sheet {
        origin: Some(origin.clone()),
        ..Default::default()
    };
    let reply = team.execute(&review, plan, snap, &mut sheet)?;
    assert_eq!(
        reply,
        Reply::Parted {
            refused: vec![1, 2],
            fits: false
        }
    );
    assert!(team.model.wrote);
    assert!(team.model.second_due.iter().all(|due| due == &[0, 2]));
    let shown2 = sheet.shown.get(&2).context("missing bug 2 test")?;
    assert!(
        shown2.tests.iter().any(|t| t.contains("review.2")),
        "{:?}",
        shown2.tests
    );
    assert!(!sheet.shown.contains_key(&0), "misindexed test onto bug 0");
    let glm_calls: Vec<_> = sheet
        .meter
        .calls
        .iter()
        .filter(|c| c.model.as_deref() == Some(GLM) && c.severity.is_some())
        .collect();
    assert_eq!(glm_calls.len(), 2);
    for call in glm_calls {
        assert_eq!(call.severity, Some(Severity::Low));
        assert_eq!(call.member_severities, [(8, Severity::Critical)]);
    }
    saved_masked_test(repo, origin, plan, snap, &review)
}

fn saved_masked_test(
    repo: &Repo,
    origin: symbiote_engine::Origin,
    plan: &Plan,
    snap: &Snapshot,
    review: &Step,
) -> Result<()> {
    let drop_rows = "DELETE FROM talk WHERE run = 91
        AND who NOT LIKE 'review_changes+%' AND who NOT LIKE 'review_regression%#5%'";
    let rename_glm = "UPDATE talk SET who = replace(who, 'review_regression', 'review_changes')
        WHERE run = 91 AND who LIKE 'review_regression%#5%'";
    assert_eq!(repo.write(drop_rows, [])?, 2);
    assert_eq!(repo.write(rename_glm, [])?, 1);
    let mut replay_sheet = Sheet {
        origin: Some(origin),
        ..Default::default()
    };
    let mut replay_team = Team {
        model: OutcomeModel::new("all_ok"),
        sandbox: Local(&FOLDERS, || false),
    };
    let saved_reply = replay_team.execute(review, plan, snap, &mut replay_sheet)?;
    assert_eq!(
        saved_reply,
        Reply::Parted {
            refused: vec![2],
            fits: false
        }
    );
    let kept2 = replay_sheet
        .shown
        .get(&2)
        .context("saved() lost bug 2 test")?;
    assert!(kept2.tests.iter().any(|t| t.contains("review.2")));
    assert!(!replay_sheet.shown.contains_key(&0));
    Ok(())
}

struct ResumeModel {
    cut_on: Option<usize>,
    calls: Vec<(String, Vec<usize>, bool)>,
}

impl Model for ResumeModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let nr = self.calls.len();
            let stage: Value = serde_json::from_str(stage_text(&request))?;
            let prompt = stage["instructions"].as_str().context("missing prompt")?;
            let is_changes = prompt.contains("Compare the whole patch");
            let is_scoped = prompt.contains("ASSIGNED BUGS ONLY");
            let total = 1 + stage["evidence"]["proof"]["rest"]
                .as_array()
                .map_or(0, Vec::len);
            let due = assigned_bugs(prompt, total);
            self.calls.push((voter.clone(), due.clone(), is_scoped));
            if self.cut_on == Some(nr) {
                return Err(BudgetStop("inference limit").into());
            }
            let usage = json!({"input_tokens": 10, "output_tokens": 5});
            let vote = if is_changes && !is_scoped {
                json!({"approve": false, "reason": "regression", "summary": "A broke",
                       "bugs": [0], "severity": ["high", "high"]})
            } else if is_changes {
                json!({"approve": true, "reason": "supported", "summary": "ok",
                       "bugs": [], "severity": ["high"]})
            } else {
                let bugs: Vec<_> = due
                    .iter()
                    .map(|&n| {
                        json!({"nr": n, "approve": true, "reason": "supported",
                                     "summary": "ok"})
                    })
                    .collect();
                json!({"bugs": bugs})
            };
            Ok(metered_response(vote, usage))
        })
    }
}

fn resumed_masked_seat(repo: &Repo, plan: &mut Plan, snap: &Snapshot, reverse: bool) -> Result<()> {
    plan.standings = Default::default();
    if reverse {
        ranked(plan, [ERGO, GLM]);
    }
    let review = listed_as(plan, snap, 2)?;
    let run = 95 + u64::from(reverse);
    let origin = begun(repo, run)?;
    let mut team = Team {
        model: ResumeModel {
            cut_on: Some(3),
            calls: vec![],
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut first = Sheet {
        origin: Some(origin.clone()),
        ..Default::default()
    };
    let fault = team.execute(&review, plan, snap, &mut first).unwrap_err();
    assert!(fault.is::<BudgetStop>());
    assert_eq!(team.model.calls.len(), 4);
    assert!(
        team.model.calls[2..]
            .iter()
            .all(|(_, due, s)| due == &[1] && *s)
    );
    let names = repo.read::<String>("SELECT json_quote(who) FROM talk WHERE run = ?1", [run])?;
    assert!(names.iter().any(|who| who.contains("#2 ")), "{names:?}");
    if reverse {
        ranked(plan, [GLM, ERGO]);
    } else {
        ranked(plan, [ERGO, GLM]);
    }
    team.model.cut_on = None;
    let mut resumed = Sheet {
        origin: Some(origin),
        ..Default::default()
    };
    let reply = team.execute(&review, plan, snap, &mut resumed)?;
    assert_eq!(
        reply,
        Reply::Parted {
            refused: vec![0],
            fits: false
        }
    );
    let after = &team.model.calls[4..];
    assert_eq!(
        after.len(),
        1,
        "re-paid or fell back to parallel: {after:?}"
    );
    assert_eq!(after[0].1, [1]);
    assert!(after[0].2);
    Ok(())
}
