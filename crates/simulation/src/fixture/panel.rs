use super::*;
use std::sync::{Arc, atomic::AtomicUsize};
use symbiote_core::Severity;
use symbiote_core::standing::Truth;
use symbiote_engine::BudgetStop;
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, KIMI, MODELS};
use symbiote_providers::model::{Finish, Usage};

pub(super) fn efficiency_pool_and_panel_replay() -> Result<()> {
    let dir = tempdir()?;

    install_panel_project(dir.path())?;
    let repo = fixture_repo(dir.path())?;
    symbiote_engine::atomic(&repo.state_dir, "policy.json", br#"{"max_files":6}"#)?;
    let mut plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/server/a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    plan.lens = symbiote_core::Lens::Break;
    let snap = repo.snapshot(&plan)?;
    assert!(
        snap.companions.len() >= 3,
        "expected >= 3 companions for Break repair routing check"
    );

    panel_repair(&plan, &snap)?;
    twice(&plan, &snap)?;
    seats(&mut plan, &snap)?;
    let known = plan.standings.clone();
    disputed(&mut plan, &snap)?;
    together(&mut plan, &snap)?;
    ruled(&mut plan, &snap)?;
    shared(&mut plan, &snap)?;
    crowded(&mut plan, &snap)?;
    for cut_off in 1..=3 {
        ordered(&repo, &mut plan, &snap, cut_off)?;
    }
    kept_words(&repo, &mut plan, &snap)?;
    paused(&repo, &mut plan, &snap)?;
    replaced(&repo, &mut plan, &snap)?;
    plan.standings = known;
    resumed(&repo, &mut plan, &snap)
}

pub(super) fn install_panel_project(root: &Path) -> Result<()> {
    fs::write(
        root.join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::create_dir_all(root.join("src/server"))?;
    fs::write(
        root.join("src/server/a.ts"),
        "import { b } from './b'\nimport { c } from './c'\n\
            import { d } from './d'\n\
            export function run(n: number) { return b(n) + c(n) + d(n) }\n",
    )?;
    fs::write(
        root.join("src/server/b.ts"),
        "export function b(n: number) { return n + 1 }\n",
    )?;
    fs::write(
        root.join("src/server/c.ts"),
        "export function c(n: number) { return n + 2 }\n",
    )?;
    fs::write(
        root.join("src/server/d.ts"),
        "export function d(n: number) { return n + 3 }\n",
    )?;

    Ok(())
}

fn fixed(snap: &Snapshot) -> Result<symbiote_core::Edit> {
    let fix = ["src/server/a.ts", "b(n) + c(n)", "b(n)"];
    assert!(snap.path().join(fix[0]).is_file());
    whole(snap.path(), edits(&[fix]))
}

fn panel_repair(plan: &Plan, snap: &Snapshot) -> Result<()> {
    let [par_count, glm_repair] = [(); 2].map(|_| Arc::new(AtomicUsize::new(0)));
    let mut team = Team {
        model: ParallelPanelModel {
            parallel_used: par_count.clone(),
            repair_model: glm_repair.clone(),
            faults: Faults::None,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim {
            title: "retry race".into(),
            probe: "import { test, expect } from 'bun:test'\ntest('t', () => expect(1).toBe(2))\n"
                .into(),
            severity: Some(Severity::Low),
            ..Default::default()
        },
        failure: "t: Expected: 2 | Received: 1".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let mut jsheet = symbiote_engine::Sheet::default();
    let jreply = team.execute(&Step::Judge(proof.clone()), plan, snap, &mut jsheet)?;
    assert!(jreply == Reply::Judge(true));
    assert_eq!(
        jsheet.meter.calls.len(),
        3,
        "a refused claim needs a second and third judge"
    );
    assert_eq!(jsheet.meter.severity, Some(Severity::High));
    let grades = jsheet.meter.calls.iter().map(|call| call.severity);
    assert!(grades.eq([Some(Severity::Low), Some(Severity::High), None]));
    let calls = jsheet.meter.calls.iter();
    let asked = calls.filter_map(|call| call.model.as_deref());
    assert!(asked.eq([ERGO, GLM, KIMI]), "the wrong judges");
    assert_eq!(par_count.load(std::sync::atomic::Ordering::SeqCst), 0);
    let review = Step::Review(symbiote_core::Candidate {
        proof: proof.clone(),
        edit: fixed(snap)?,
    });
    let mut vsheet = symbiote_engine::Sheet::default();
    let vreply = team.execute(&review, plan, snap, &mut vsheet)?;
    assert!(vreply == Reply::Review(true));
    assert_eq!(vsheet.meter.severity, None);
    let grades = vsheet.meter.calls.iter().map(|call| call.severity);
    assert!(grades.eq([Some(Severity::High), Some(Severity::Low), None]));
    assert_eq!(par_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(vsheet.meter.calls.iter().all(|call| call.summary.is_none()));
    let calls = vsheet.meter.calls.iter();
    let asked = calls.filter_map(|call| call.model.as_deref());
    assert!(asked.eq([ERGO, GLM, KIMI]), "the wrong reviewers");
    let mut calls = jsheet.meter.calls.iter().chain(&vsheet.meter.calls);
    assert!(
        calls.all(|call| call.instead_of.is_none()),
        "replaced a vote"
    );
    let rules = [&jsheet, &vsheet].map(|sheet| sheet.meter.rule_id.as_deref());
    assert_eq!(rules, [None, Some("retry_race")], "the fix lost its rule");
    interrupted_panel(team.model.clone(), plan, snap, &review)?;
    billed(plan, snap, &Step::Judge(proof.clone()))?;
    let mut rsheet = symbiote_engine::Sheet::default();
    let repair = team.execute(&Step::Repair(proof), plan, snap, &mut rsheet)?;
    assert!(matches!(repair, Reply::Repair(_)));
    assert!(glm_repair.load(std::sync::atomic::Ordering::SeqCst) == 1);
    assert_eq!(rsheet.meter.model.as_deref(), Some(ERGO));
    serious(&mut team, plan, snap, review)
}

fn serious(
    team: &mut Team<ParallelPanelModel, Disposable>,
    plan: &Plan,
    snap: &Snapshot,
    mut review: Step,
) -> Result<()> {
    let Step::Review(fix) = &mut review else {
        unreachable!()
    };
    fix.proof.claim.severity = Some(Severity::High);
    let mut plan = plan.clone();
    for (reason, parallel) in [("regression", 2), ("incomplete", 3)] {
        if parallel == 3 {
            for model in [ERGO, GLM] {
                plan.standings.reviewed(model, None, 10_000_000, 1.0);
            }
            assert_eq!(plan.standings.review_first([ERGO, GLM]), Some(0));
            plan.standings.pressed(-1.0);
        }
        team.model.faults = Faults::Refuse(reason);
        team.model.parallel_used.store(0, Ordering::SeqCst);
        let mut sheet = Sheet::default();
        let reply = team.execute(&review, &plan, snap, &mut sheet)?;
        assert!(reply == Reply::Review(false));
        assert_eq!(team.model.parallel_used.load(Ordering::SeqCst), parallel);
        assert_eq!(sheet.meter.reason.as_deref(), Some(reason));
        let meter: symbiote_engine::Meter = serde_json::from_value(json!(sheet.meter))?;
        let calls = &meter.calls;
        assert_eq!(calls.len(), 4);
        let votes = calls.iter().filter_map(|call| call.reason.as_deref());
        assert!(
            votes.eq(["approved", "rejected"]),
            "the standings count each answer"
        );
        for (pair, model) in calls.chunks_exact(2).zip([ERGO, GLM]) {
            for call in pair {
                assert_eq!(call.model.as_deref(), Some(model));
                assert!(call.duration_ms.is_some());
                assert!(call.estimated_nano_usd.is_some_and(|cost| cost > 0));
            }
            let summaries = pair.iter().filter_map(|call| call.summary.as_deref());
            let mut summaries = Vec::from_iter(summaries);
            summaries.sort_unstable();
            let expected = match (model, reason) {
                (GLM, "regression") => [
                    "review_changes rejected regression",
                    "review_open approved supported",
                ],
                (GLM, _) => [
                    "review_changes approved supported",
                    "review_open rejected incomplete",
                ],
                _ => [
                    "review_changes approved supported",
                    "review_open approved supported",
                ],
            };
            assert_eq!(summaries, expected);
        }
    }
    partial(&plan, snap, &review)
}

fn partial(plan: &Plan, snap: &Snapshot, review: &Step) -> Result<()> {
    for silent in 0..4 {
        let model = Seated {
            silent: Some(silent),
            ..Seated::default()
        };
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team { model, sandbox };
        let mut sheet = Sheet::default();
        assert!(team.execute(review, plan, snap, &mut sheet)? == Reply::Review(true));
        let calls = &sheet.meter.calls;
        assert_eq!(calls.len(), 6, "approved with an answer missing");
        let gone = [ERGO, GLM][silent / 2];
        assert_eq!(calls[4].instead_of.as_deref(), Some(gone));
        let family = symbiote_core::model_family;
        let spare = calls[4].model.as_deref().context("missing stand-in")?;
        assert!(![ERGO, GLM].map(family).contains(&family(spare)));
        assert_eq!(calls[5].model.as_deref(), Some(spare));
        let told = calls[4..].iter().filter_map(|call| call.summary.as_deref());
        let mut told = Vec::from_iter(told);
        told.sort_unstable();
        let both = [
            "review_changes approved supported",
            "review_open approved supported",
        ];
        assert_eq!(told, both, "the stand-in heard one question");
    }
    let model = Seated::default();
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let mut team = Team { model, sandbox };
    let related = MODELS.iter().copied().filter(|id| *id != KIMI);
    let mut sheet = Sheet {
        exclude_models: related.map(str::to_owned).collect(),
        writers: vec![ERGO.to_owned()],
        ..Sheet::default()
    };
    assert!(team.execute(review, plan, snap, &mut sheet)? == Reply::Review(true));
    let asked = &team.model.asked;
    assert!(asked.iter().all(|model| model != ERGO));
    assert_eq!(asked.iter().filter(|model| *model == KIMI).count(), 2);
    assert_eq!(asked.len(), 4);
    Ok(())
}

fn seats(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    use symbiote_core::Action::{Judge, Review};
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim::default(),
        failure: "x".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    for (turn, job) in (0..40).flat_map(|turn| [(turn, Judge), (turn, Review)]) {
        for (model, caught) in [(ERGO, 10), (DEEPSEEK, 9), (GLM, 8)] {
            let standings = &mut plan.standings;
            standings.tried(job, model, Truth::Shown(true), true, 1.0);
            standings.tried(job, model, Truth::Shown(false), turn % 10 < caught, 1.0);
        }
    }
    let judge = Step::Judge(proof.clone());
    let review = Step::Review(symbiote_core::Candidate {
        proof,
        edit: fixed(snap)?,
    });
    use symbiote_core::standing::Seat::{Known, Trial};
    let (unsure, worse) = ("ambiguous", "regression");
    for (step, silent, refuses, seats) in [
        (&judge, None, None, vec![Known]),
        (&judge, Some(0), None, vec![Known; 2]),
        (&judge, None, Some((0, worse)), vec![Known, Trial, Known]),
        (
            &judge,
            Some(0),
            Some((1, unsure)),
            vec![Known, Known, Trial, Known],
        ),
        (
            &judge,
            Some(1),
            Some((0, unsure)),
            vec![Known, Trial, Known, Known],
        ),
        (&review, None, None, vec![Known, Trial]),
        (&review, Some(0), None, vec![Known, Trial, Known]),
        (&review, None, Some((0, unsure)), vec![Known, Trial, Known]),
        (&review, None, Some((1, worse)), vec![Known, Trial, Known]),
        (
            &review,
            Some(0),
            Some((1, worse)),
            vec![Known, Trial, Known, Known],
        ),
        (
            &review,
            Some(1),
            Some((0, unsure)),
            vec![Known, Trial, Known, Known],
        ),
        (&review, None, Some((0, worse)), vec![Known, Trial]),
        (&review, Some(1), Some((0, worse)), vec![Known, Trial]),
    ] {
        seated(plan, snap, step, (silent, refuses), &seats)?;
    }
    Ok(())
}

fn seated(
    plan: &Plan,
    snap: &Snapshot,
    step: &Step,
    (silent, refuses): (Option<usize>, Option<(usize, &'static str)>),
    seats: &[symbiote_core::standing::Seat],
) -> Result<()> {
    let job = step.action().context("no job")?;
    let mut team = Team {
        model: Seated {
            silent,
            cut_off: None,
            refuses,
            asked: vec![],
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(step, plan, snap, &mut sheet)?;
    let graded = job == symbiote_core::Action::Judge && refuses == Some((0, "regression"));
    assert_eq!(sheet.meter.severity, graded.then_some(Severity::Low));
    let is_worse = job == symbiote_core::Action::Review && refuses == Some((0, "regression"));
    let is_yes = matches!(reply, Reply::Judge(true) | Reply::Review(true));
    assert_eq!(is_yes, !is_worse);
    assert_eq!(
        is_worse,
        sheet.meter.reason.as_deref() == Some("regression")
    );
    let asked = &team.model.asked;
    let told = format!("{asked:?}: {silent:?} hung, {refuses:?} refused");
    assert_eq!(asked.len(), seats.len(), "{told}");
    for (nr, seat) in seats.iter().enumerate() {
        let left = plan.standings.line(job, MODELS, &asked[..nr]);
        let family = symbiote_core::model_family(&asked[nr]);
        let mut others = left.iter().map(|model| symbiote_core::model_family(model));
        assert!(others.any(|other| other == family), "{told}: asked twice");
        let is_trial = *seat == symbiote_core::standing::Seat::Trial;
        assert!(left[0] == asked[nr] || is_trial, "{told}: seat {nr}");
    }
    Ok(())
}

pub(super) fn ranked(plan: &mut Plan, [lead, strict]: [&str; 2]) {
    let job = symbiote_core::Action::Review;
    assert_ne!(lead, strict);
    plan.standings = Default::default();
    let votes = &mut plan.standings;
    for model in MODELS {
        let right = 100 * u8::from(*model == lead) + 80 * u8::from(*model == strict);
        votes.starts(job, model, [right, 100]);
    }
    assert_eq!(votes.line(job, MODELS, &[])[0], lead);
    votes.reviewed(lead, Some(true), 2_000_000, 0.0);
    votes.reviewed(strict, Some(false), 1_000_000, 0.0);
    assert_eq!(votes.review_first([lead, strict]), Some(1));
    assert_eq!(votes.review_first([strict, lead]), Some(0));
}

fn proposal(snap: &Snapshot, severity: Option<Severity>) -> Result<Step> {
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim {
            severity,
            ..Default::default()
        },
        failure: "x".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let edit = fixed(snap)?;
    Ok(Step::Review(symbiote_core::Candidate { proof, edit }))
}

#[derive(Default)]
struct Disputed {
    asked: Vec<String>,
    told: Vec<Value>,
}

impl Model for Disputed {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let stage = request["messages"][2]["content"].as_str();
            let stage: Value = serde_json::from_str(stage.context("no stage")?)?;
            self.asked.push(voter.clone());
            self.told.extend(stage.get("dispute").cloned());
            let is_yes = voter != GLM;
            let reason = ["ambiguous", "supported"][usize::from(is_yes)];
            let vote = json!({"approve": is_yes, "reason": reason, "summary": voter});
            let usage = json!({"input_tokens":10,"output_tokens":5});
            Ok(metered_response(vote, usage))
        })
    }
}

fn disputed(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let review = proposal(snap, Some(Severity::High))?;
    let mut told = vec![];
    for (is_ordered, first) in [(false, ERGO), (true, GLM)] {
        plan.standings = Default::default();
        if is_ordered {
            ranked(plan, [ERGO, GLM]);
        }
        let model = Disputed::default();
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team { model, sandbox };
        let mut sheet = Sheet::default();
        assert!(team.execute(&review, plan, snap, &mut sheet)? == Reply::Review(true));
        assert_eq!(team.model.asked[0], first);
        assert_eq!(team.model.told.len(), 1);
        told.append(&mut team.model.told);
    }
    assert_eq!(told[0], told[1], "the arbiter saw the positions reversed");
    Ok(())
}

const RULED: [[&str; 2]; 2] = [
    [
        "The first limit holds always",
        "The first limit holds only by day",
    ],
    [
        "The second limit holds always",
        "The second limit holds only by night",
    ],
];

pub(super) fn assigned_bugs(prompt: &str, total: usize) -> Vec<usize> {
    assert!(total > 0);
    let prefix = "Review only bug numbers [";
    let Some((_, rest)) = prompt.split_once(prefix) else {
        return (0..total).collect();
    };
    let (list, _) = rest.split_once(']').expect("closing bracket");
    let due: Vec<usize> = list
        .split(',')
        .map(|nr| nr.trim().parse::<usize>().expect("bug index"))
        .collect();
    assert!(!due.is_empty() && due.len() < total);
    due
}

struct Listing {
    reason: &'static str,
    says: [(&'static str, &'static [usize]); 2],
    mistake: Option<&'static str>,
    has_rules: bool,
    asked: Vec<String>,
}

impl Listing {
    fn open_bugs(
        &self,
        due: &[usize],
        answers: bool,
        says: &[usize],
        mistake: Option<&str>,
        source: &str,
    ) -> Value {
        assert!(!due.is_empty());
        let yes = json!({"approve": true, "reason": "supported", "summary": "x"});
        let bugs: Vec<_> = due
            .iter()
            .rev()
            .map(|&nr| {
                let ways = json!([{"way": "x", "where": "a.ts:1", "closed": false}]);
                let mut own = match answers && says.contains(&nr) {
                    true => json!({"approve": false, "reason": self.reason, "summary": "x",
                        "ways": ways, "quotes": {"rule": RULED[1][0], "source": source}}),
                    false => yes.clone(),
                };
                own["nr"] = json!(nr + usize::from(mistake.is_some() && nr == 0));
                let grade = ["low", "critical"][nr];
                own["severity"] = json!(if self.has_rules { "medium" } else { grade });
                own
            })
            .collect();
        assert_eq!(bugs.len(), due.len());
        json!({"bugs": bugs})
    }
}

impl Model for Listing {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        self.asked.push(voter.clone());
        model::scripted(input, |request| {
            let usage = json!({"input_tokens":10,"output_tokens":5});
            let yes = json!({"approve": true, "reason": "supported", "summary": "x"});
            let stage: Value = serde_json::from_str(stage_text(&request))?;
            assert!(!stage["evidence"].to_string().contains("severity"));
            let changes = request.to_string().contains("Compare the whole patch");
            let prompt = stage["instructions"].as_str().context("missing prompt")?;
            assert_eq!(prompt.contains(r#""severity":["#), changes);
            assert_eq!(prompt.matches("CLAIM CHECK").count(), 1);
            assert!(!prompt.contains("{question}") && !prompt.contains("{first}"));
            let messages = request["messages"].as_array().context("missing messages")?;
            let is_again = request.to_string().contains("only wrong with quotes");
            let is_late = messages.len() > 3 && !is_again;
            if let Some(last) = messages.last().filter(|_| is_late) {
                let retry = last["content"].as_str().context("missing correction")?;
                assert_eq!(retry.contains("only the responsible"), changes);
                assert_eq!(retry.contains("one verdict per bug"), !changes);
            }
            let is_own = |(who, _): &&(&str, _)| match *who {
                "spare" => ![ERGO, GLM].contains(&&*voter),
                who => who == voter,
            };
            if self.has_rules {
                let told = merge_payload(&request)?["request"].clone();
                let told = told.as_str().context("no rules")?;
                assert_eq!(told.matches("one invariant that must hold").count(), 1);
                assert!((0..2).all(|nr| told.contains(&format!("\"bugs\":[{nr}]"))));
            }
            let source = [RULED[0][1], RULED[1][1]][usize::from(is_again)];
            let says = self.says.iter().find(is_own);
            let says = says.map_or(&[][..], |(_, says)| says);
            let answers = changes == (self.reason == "regression");
            let mistake = answers.then(|| self.mistake.take()).flatten();
            let due = assigned_bugs(prompt, 2);
            if !changes {
                return Ok(metered_response(
                    self.open_bugs(&due, answers, says, mistake, source),
                    usage,
                ));
            }
            let bugs = if answers { says } else { &[] };
            let mut vote = if bugs.is_empty() {
                yes
            } else {
                json!({"approve":false,"reason":self.reason,"summary":"x"})
            };
            vote["severity"] = json!(
                due.iter()
                    .map(|&nr| ["low", "critical"][nr])
                    .collect::<Vec<_>>()
            );
            match mistake {
                Some("missing") => {}
                Some("empty") => vote["bugs"] = json!([]),
                Some("yes") => vote = json!({"approve":true,"reason":"regression","bugs":[]}),
                Some("duplicate") => vote["bugs"] = json!([1, 1]),
                None => vote["bugs"] = json!(bugs),
                _ => unreachable!(),
            }
            Ok(metered_response(vote, usage))
        })
    }
}

pub(super) fn listed_as(plan: &Plan, snap: &Snapshot, count: usize) -> Result<Step> {
    let review = proposal(snap, Some(Severity::High))?;
    Ok(list(plan, review, count))
}

pub(super) fn list(plan: &Plan, mut review: Step, count: usize) -> Step {
    let Step::Review(fix) = &mut review else {
        unreachable!()
    };
    let part = symbiote_core::pile::Part {
        pieces: vec![0],
        test: None,
        invariant: None,
    };
    fix.edit.parts = vec![part; count];
    let first = fix.proof.clone();
    let rest = (1..count as u64).map(|nr| symbiote_core::pile::Listed {
        run: 6 + nr,
        target: plan.target.clone(),
        proof: first.clone(),
    });
    fix.proof.rest = rest.collect();
    assert_eq!(fix.edit.bugs(), count);
    assert!(fix.edit.is_split(count));
    review
}

fn check_together_grades(
    sheet: &Sheet,
    reason: &str,
    first_says: &[usize],
    expected: usize,
    case: &str,
) {
    let graded = sheet
        .meter
        .calls
        .iter()
        .filter(|c| c.severity.is_some() || !c.member_severities.is_empty());
    assert_eq!(graded.clone().count(), expected, "{case}");
    let narrowed = matches!(reason, "incomplete" | "regression") && first_says.len() == 1;
    for call in graded {
        let scoped = narrowed && call.model.as_deref() == Some(ERGO);
        let want_lead = (!(scoped && first_says == [0])).then_some(Severity::Low);
        let want_rest = if scoped && first_says == [1] {
            vec![]
        } else {
            vec![(7, Severity::Critical)]
        };
        assert_eq!(call.severity, want_lead, "{case}");
        assert_eq!(call.member_severities, want_rest, "{case}");
    }
}

fn together(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    ranked(plan, [ERGO, GLM]);
    let review = listed_as(plan, snap, 2)?;
    let (shown, unsure) = ("incomplete", "ambiguous");
    type Told = &'static [usize];
    type Case = (&'static str, [Told; 2], Option<&'static str>, usize, Told);
    let cases: [Case; 13] = [
        (shown, [&[0, 1], &[]], None, 2, &[0, 1]),
        (shown, [&[0], &[]], None, 4, &[0]),
        (shown, [&[0], &[]], Some("duplicate"), 5, &[0]),
        ("regression", [&[1], &[]], Some("duplicate"), 5, &[1]),
        ("regression", [&[1], &[]], Some("empty"), 5, &[1]),
        ("regression", [&[0, 1], &[]], Some("missing"), 3, &[0, 1]),
        ("regression", [&[], &[]], Some("missing"), 5, &[]),
        ("regression", [&[], &[]], Some("yes"), 5, &[]),
        (unsure, [&[1], &[1]], None, 5, &[1]),
        (unsure, [&[1], &[]], None, 5, &[]),
        ("invalid_probe", [&[1], &[1]], None, 5, &[1]),
        ("wrong_behavior", [&[0], &[0]], None, 5, &[0]),
        ("wrong_invariant", [&[1], &[1]], None, 5, &[1]),
    ];
    for (reason, says, mistake, count, refused) in cases {
        let model = Listing {
            reason,
            says: [(GLM, says[0]), ("spare", says[1])],
            mistake,
            has_rules: false,
            asked: vec![],
        };
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team { model, sandbox };
        let mut sheet = Sheet::default();
        let reply = team.execute(&review, plan, snap, &mut sheet)?;
        let case = format!("{reason} {says:?}: {:?}", team.model.asked);
        let expected = match refused.len() {
            0 | 2 => Reply::Review(refused.is_empty()),
            _ => Reply::Parted {
                refused: refused.to_vec(),
                fits: false,
            },
        };
        assert!(reply == expected, "{case}");
        assert_eq!(team.model.asked.len(), count, "{case}");
        check_together_grades(
            &sheet,
            reason,
            says[0],
            count - usize::from(mistake.is_some()),
            &case,
        );
        let is_refused = |nr| sheet.refused.iter().any(|own| own.0 == nr);
        assert_eq!(
            [0, 1].map(is_refused),
            [0, 1].map(|nr| refused.contains(&nr))
        );
        let unreal = match reason {
            "invalid_probe" => vec![(1, Reply::InvalidProbe)],
            "wrong_behavior" => vec![(0, Reply::Judge(false))],
            _ => vec![],
        };
        assert!(sheet.unreal == unreal, "{case}: {:?}", sheet.unreal);
    }
    Ok(())
}

fn ruled(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let review = listed_as(plan, snap, 2)?;
    let rules = RULED.map(|[rule, passage]| symbiote_engine::Basis {
        request: json!({"invariant": rule, "passage": passage}),
        ..Default::default()
    });
    let [own, other] = rules;
    (plan.basis, plan.others) = (Some(own), vec![other]);
    let model = Listing {
        reason: "wrong_invariant",
        says: [(GLM, &[1]), ("spare", &[1])],
        mistake: None,
        has_rules: true,
        asked: vec![],
    };
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let mut team = Team { model, sandbox };
    let mut sheet = Sheet::default();
    let reply = team.execute(&review, plan, snap, &mut sheet)?;
    (plan.basis, plan.others) = (None, vec![]);
    let due = Reply::Parted {
        refused: vec![1],
        fits: false,
    };
    assert!(reply == due);
    assert!(sheet.unreal == [(1, Reply::WrongInvariant)]);
    assert_eq!(
        team.model.asked.len(),
        7,
        "held against another bug's source"
    );
    let calls = sheet
        .meter
        .calls
        .iter()
        .filter(|c| c.member_votes.contains(&(7, Some(false))));
    assert_eq!(calls.clone().count(), 2);
    for call in calls {
        assert_eq!(call.member_severities, [(7, Severity::Medium)]);
        assert_ne!(call.reason.as_deref(), Some("approved"));
    }
    for call in sheet
        .meter
        .calls
        .iter()
        .filter(|c| c.reason.as_deref() == Some("approved"))
    {
        assert_eq!(call.severity, Some(Severity::Low));
    }
    let why = &sheet.refused[0].2;
    assert!(why.contains(RULED[1][1]), "{why}");
    Ok(())
}

struct Shared(bool);

impl Model for Shared {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let usage = json!({"input_tokens":10,"output_tokens":5});
            let bugs = if self.0 { [1, 0] } else { [0, 1] };
            let vote = if stage_text(&request).contains("Compare the whole patch") {
                json!({"approve":false,"bugs":bugs,"reason":"sources_disagree",
                    "summary":"conflict","severity":["high","low"],"quotes":{
                        "rule":RULED[1][0],"path":"rule.test.ts","source":RULED[1][1]}})
            } else {
                json!({"bugs":[{"nr":0,"approve":true,"reason":"supported"},
                    {"nr":1,"approve":true,"reason":"supported"}]})
            };
            Ok(metered_response(vote, usage))
        })
    }
}

fn shared(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let review = listed_as(plan, snap, 2)?;
    let mut plan = plan.clone();
    plan.context.push("rule.test.ts".into());
    fs::write(snap.path().join("rule.test.ts"), RULED[1][1])?;
    let rule = |nr: usize| symbiote_engine::Basis {
        request: json!({"invariant":RULED[nr][0]}),
        ..Default::default()
    };
    let mut guess = rule(0);
    guess.request["starts"] = json!([]);
    (plan.basis, plan.others) = (Some(guess), vec![rule(1)]);
    for reverse in [false, true] {
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team {
            model: Shared(reverse),
            sandbox,
        };
        let mut sheet = Sheet::default();
        assert_eq!(
            team.execute(&review, &plan, snap, &mut sheet)?,
            Reply::Review(false)
        );
        assert_eq!(
            sheet.unreal,
            [(0, Reply::WrongInvariant), (1, Reply::SourcesDisagree)]
        );
        for (nr, _, why) in sheet.refused {
            assert_eq!(why.contains(RULED[1][1]), nr == 1);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Crowd(Vec<String>);

impl Model for Crowd {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        if !self.0.contains(&voter) {
            self.0.push(voter.clone());
        }
        let at = self.0.iter().position(|own| *own == voter);
        let at = at.context("no voter")?;
        model::scripted(input, |request| {
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if request.to_string().contains("Compare the whole patch") {
                let stage: Value = serde_json::from_str(stage_text(&request))?;
                let prompt = stage["instructions"].as_str().context("missing prompt")?;
                let due = assigned_bugs(prompt, 2);
                let veto = if due.contains(&0) {
                    json!({"approve": false, "reason": "regression", "summary": "x", "bugs": [0]})
                } else {
                    json!({"approve": true, "reason": "supported", "bugs": []})
                };
                return Ok(metered_response(veto, usage));
            }
            ensure!(at > 1, "Boundless HTTP 502");
            let yes = json!({"nr": 0, "approve": true, "reason": "supported"});
            let mut other = json!({"nr": 1, "approve": true, "reason": "supported"});
            if at == 3 {
                other = json!({"nr": 1, "approve": false, "reason": "ambiguous"});
            }
            Ok(metered_response(json!({"bugs": [yes, other]}), usage))
        })
    }
}

fn crowded(plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    plan.standings = Default::default();
    let review = listed_as(plan, snap, 2)?;
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let model = Crowd::default();
    let mut team = Team { model, sandbox };
    let mut sheet = Sheet::default();
    let reply = team.execute(&review, plan, snap, &mut sheet)?;
    let left = Reply::Parted {
        refused: vec![0],
        fits: false,
    };
    assert!(reply == left);
    assert_eq!(team.model.0.len(), 5, "{:?}", team.model.0);
    let vetoes = sheet.refused.iter().filter(|own| own.0 == 0).count();
    assert_eq!(vetoes, 1, "counted a vote on a bug already refused");
    let votes = sheet.meter.calls.iter().flat_map(|call| &call.member_votes);
    let votes: Vec<_> = votes.filter_map(|(_, vote)| *vote).collect();
    assert_eq!(
        votes,
        [true, false, true],
        "lost dissent on the accepted bug"
    );
    Ok(())
}

pub(super) fn begun(repo: &Repo, run: u64) -> Result<symbiote_engine::Origin> {
    let insert = "INSERT INTO run (id, record, written) VALUES (?1, '{}', ?1)";
    assert_eq!(repo.write(insert, [run])?, 1);
    Ok(symbiote_engine::Origin {
        project: repo.project(),
        run,
        attempt: 1,
        step: "any".into(),
    })
}

fn ordered(repo: &Repo, plan: &mut Plan, snap: &Snapshot, cut_off: usize) -> Result<()> {
    let review = proposal(snap, Some(Severity::Critical))?;
    let run = 1 + cut_off as u64;
    let origin = begun(repo, run)?;
    let sheet = || Sheet {
        origin: Some(origin.clone()),
        ..Default::default()
    };
    let model = Seated {
        silent: None,
        cut_off: Some(cut_off),
        refuses: None,
        asked: vec![],
    };
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let mut team = Team { model, sandbox };
    ranked(plan, [ERGO, GLM]);
    let mut first = sheet();
    let fault = team.execute(&review, plan, snap, &mut first);
    let fault = fault.expect_err("went on without money");
    assert!(fault.is::<BudgetStop>());
    assert_eq!(first.meter.calls.len(), cut_off + 1);
    let order = [GLM, GLM, ERGO, ERGO];
    assert_eq!(team.model.asked, order[..=cut_off]);
    let gone = "DELETE FROM talk WHERE rowid = (SELECT max(rowid) FROM talk WHERE run = ?1)";
    assert_eq!(repo.write(gone, [run])?, 1);
    ranked(plan, [GLM, ERGO]);
    team.model.cut_off = None;
    let mut resumed = sheet();
    let reply = team.execute(&review, plan, snap, &mut resumed)?;
    assert!(reply == Reply::Review(true));
    let asked = &team.model.asked[cut_off + 1..];
    assert_eq!(asked, &order[cut_off..], "paid again or turned the order");
    let calls = &resumed.meter.calls;
    assert_eq!(calls.len(), order.len());
    for call in calls {
        assert_eq!(call.summary.is_some(), call.input_tokens.is_some());
    }
    Ok(())
}

struct Said {
    refuses: Vec<&'static str>,
    garbles: Option<&'static str>,
    is_hung: bool,
    is_strict: bool,
    asked: Vec<String>,
}

impl Model for Said {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id;
        self.asked.push(voter.to_owned());
        ensure!(
            !self.is_hung || self.garbles != Some(voter),
            "Boundless HTTP 502"
        );
        let is_spare = self.is_strict && ![ERGO, GLM].contains(&voter);
        let vote = if self.garbles == Some(voter) {
            json!({"approve": false, "reason": "unsure", "summary": "x"})
        } else if is_spare || self.refuses.contains(&voter) {
            let reason = ["ambiguous", "regression"][usize::from(is_spare)];
            json!({"approve": false, "reason": reason, "summary": "x"})
        } else {
            json!({"approve": true, "reason": "supported", "summary": "x"})
        };
        let usage = json!({"input_tokens":10,"output_tokens":5});
        model::scripted(input, |_| Ok(metered_response(vote, usage)))
    }
}

fn kept_words(repo: &Repo, plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    plan.standings = Default::default();
    let [plain, serious] = [None, Some(Severity::Critical)].map(|harm| proposal(snap, harm));
    let (plain, serious) = (plain?, serious?);
    let ask = |origin: &symbiote_engine::Origin, step: &Step, said| -> Result<_> {
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let model: Said = said;
        let mut team = Team { model, sandbox };
        let mut sheet = Sheet {
            origin: Some(origin.clone()),
            ..Default::default()
        };
        let reply = team.execute(step, plan, snap, &mut sheet)?;
        Ok((reply, team.model.asked))
    };
    let said = |garbles, refuses, is_strict| Said {
        refuses,
        garbles,
        is_hung: false,
        is_strict,
        asked: vec![],
    };
    let vetoed = begun(repo, 5)?;
    let (reply, asked) = ask(&vetoed, &serious, said(Some(ERGO), vec![], true))?;
    assert!(reply == Reply::Review(false));
    assert_eq!(asked.len(), 6);
    let (reply, asked) = ask(&vetoed, &serious, said(None, vec![], false))?;
    assert!(reply == Reply::Review(false), "lost the saved veto");
    assert!(asked.is_empty(), "paid again: {asked:?}");

    let late = begun(repo, 9)?;
    let mut hung = said(Some(ERGO), vec![], true);
    hung.is_hung = true;
    let (reply, asked) = ask(&late, &serious, hung)?;
    assert!(reply == Reply::Review(false));
    assert_eq!(asked.len(), 6);
    let (reply, asked) = ask(&late, &serious, said(None, vec![], false))?;
    assert!(
        reply == Reply::Review(false),
        "never read the stand-in's veto"
    );
    assert_eq!(asked, [ERGO, ERGO], "paid for more than the lost answers");

    let older = begun(repo, 6)?;
    let (reply, asked) = ask(&older, &plain, said(Some(ERGO), vec![], false))?;
    assert!(reply == Reply::Review(true));
    let spare = asked.last().context("no stand-in")?.clone();
    assert_eq!(asked.len(), 3);
    assert!(![ERGO, GLM].contains(&&*spare));
    let (reply, asked) = ask(&older, &serious, said(Some(ERGO), vec![], false))?;
    assert!(reply == Reply::Review(true));
    assert_eq!(asked, [ERGO, GLM], "paid the saved stand-in again");

    let gone = "DELETE FROM talk WHERE run = ?1 AND who LIKE 'review_changes %'";
    assert_eq!(repo.write(gone, [6])?, 1);
    let (reply, asked) = ask(&older, &plain, said(None, vec![ERGO], false))?;
    assert!(reply == Reply::Review(true));
    assert_eq!(asked, [ERGO, &*spare], "an old answer served a new dispute");
    Ok(())
}

#[derive(Default)]
struct Paused {
    says: Vec<(&'static str, &'static str)>,
    asked: Vec<(String, bool)>,
}

impl Model for Paused {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        model::scripted(input, |request| {
            let is_open = request
                .to_string()
                .contains("still happen with this patch?");
            self.asked.push((voter.clone(), is_open));
            let says = self.says.iter().find(|(who, _)| *who == voter);
            let reason = match says.map(|(_, says)| *says) {
                Some("pause") => return Err(BudgetStop("inference limit").into()),
                Some("half") if is_open => "unsure",
                Some("ambiguous") => "ambiguous",
                Some("regression") => "regression",
                _ => "supported",
            };
            let vote = json!({"approve": reason == "supported", "reason": reason, "summary": "x"});
            let usage = json!({"input_tokens":10,"output_tokens":5});
            Ok(metered_response(vote, usage))
        })
    }
}

fn paused(repo: &Repo, plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    plan.standings = Default::default();
    let replied = "UPDATE talk SET record = json_remove(json_set(record, '$.answer', NULL,
            '$.reply', json_object('text', record ->> '$.answer', 'calls', json_array(),
                'finish', 'Stop', 'usage', json_object('stalled', json('false')))),
            '$.messages[#-1]')
        WHERE run = ?1 AND who LIKE '%' || ?2";
    for (run, first, harm, due) in [
        (10, "half", Some(Severity::Critical), true),
        (11, "regression", None, false),
        (12, "regression", None, false),
        (14, "supported", None, true),
    ] {
        let review = proposal(snap, harm)?;
        let origin = begun(repo, run)?;
        let sheet = || Sheet {
            origin: Some(origin.clone()),
            ..Default::default()
        };
        let model = Paused {
            says: vec![(ERGO, first), (GLM, "pause")],
            ..Default::default()
        };
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team { model, sandbox };
        let mut stopped = sheet();
        stopped.asks_twice = run == 14;
        let fault = team.execute(&review, plan, snap, &mut stopped);
        let fault = fault.expect_err("went on without money");
        assert!(fault.is::<BudgetStop>());
        stopped.over.sort_unstable();
        stopped.over.dedup();
        for who in &stopped.over {
            let over = "DELETE FROM talk WHERE run = ?1 AND who = ?2";
            assert_eq!(repo.write(over, (run, who))?, 1);
        }
        let copied = "UPDATE talk SET record = json_set(record, '$.original', ?2)
            WHERE run = ?1 AND who LIKE '%' || ?3";
        assert_eq!(
            repo.write(copied, (run, "a".repeat(40), ERGO))?,
            1 + usize::from(run == 14)
        );
        if run == 12 {
            assert_eq!(repo.write(replied, (run, ERGO))?, 1);
        }
        team.model = Paused::default();
        let mut resumed = sheet();
        let reply = team.execute(&review, plan, snap, &mut resumed)?;
        assert!(run != 14 || resumed.asks_twice);
        assert!(reply == Reply::Review(due), "{first} was lost");
        let own = team.model.asked.iter().filter(|(who, _)| who == ERGO);
        let own: Vec<_> = own.map(|(_, is_open)| *is_open).collect();
        assert_eq!(
            own,
            vec![true; usize::from(run == 10)],
            "paid {first} again"
        );
    }
    Ok(())
}

fn replaced(repo: &Repo, plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    plan.standings = Default::default();
    let review = proposal(snap, None)?;
    let origin = begun(repo, 13)?;
    let sheet = || Sheet {
        origin: Some(origin.clone()),
        ..Default::default()
    };
    let model = Paused {
        says: vec![(GLM, "half"), (KIMI, "ambiguous"), (DEEPSEEK, "pause")],
        ..Default::default()
    };
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let mut team = Team { model, sandbox };
    let mut stopped = sheet();
    let fault = team.execute(&review, plan, snap, &mut stopped).unwrap_err();
    assert!(fault.is::<BudgetStop>());
    let asked = team.model.asked.iter().map(|(who, _)| who.as_str());
    assert!(asked.eq([ERGO, GLM, KIMI, DEEPSEEK]));
    for who in &stopped.over {
        let over = "DELETE FROM talk WHERE run = ?1 AND who = ?2";
        assert_eq!(repo.write(over, (origin.run, who))?, 1);
    }
    team.model.asked.clear();
    team.model.says = vec![(GLM, "ambiguous"), (DEEPSEEK, "ambiguous")];
    let reply = team.execute(&review, plan, snap, &mut sheet())?;
    assert_eq!(team.model.asked, [(DEEPSEEK.to_owned(), false)]);
    assert!(reply == Reply::Review(false));
    Ok(())
}

fn resumed(repo: &Repo, plan: &mut Plan, snap: &Snapshot) -> Result<()> {
    let job = symbiote_core::Action::Review;
    let review = proposal(snap, None)?;
    let origin = begun(repo, 1)?;
    let sheet = || Sheet {
        origin: Some(origin.clone()),
        ..Default::default()
    };
    let model = Seated {
        silent: Some(0),
        cut_off: Some(2),
        refuses: None,
        asked: vec![],
    };
    let sandbox = Disposable::new(sample(Runtime::Bun))?;
    let mut team = Team { model, sandbox };
    let mut first = sheet();
    let fault = team.execute(&review, plan, snap, &mut first);
    let fault = fault.expect_err("went on without money");
    assert!(fault.is::<BudgetStop>());
    for who in &first.over {
        let over = "DELETE FROM talk WHERE run = 1 AND who = ?1";
        assert_eq!(repo.write(over, [who])?, 1);
    }
    let kept = team.model.asked[1].clone();
    plan.standings.starts(job, &kept, [200, 200]);
    assert_eq!(plan.standings.line(job, MODELS, &[])[0], kept);
    (team.model.silent, team.model.cut_off) = (None, None);
    let reply = team.execute(&review, plan, snap, &mut sheet())?;
    assert!(reply == Reply::Review(true));
    let asked = &team.model.asked[3..];
    assert_eq!(asked.len(), 1, "paid again for {kept}: {asked:?}");
    assert_ne!(asked[0], kept);
    Ok(())
}

type Case = ([Value; 3], Result<(), (&'static str, usize)>, usize);

fn cases() -> Vec<Case> {
    let no =
        |reason, ways| json!({"approve": false, "reason": reason, "summary": reason, "ways": ways});
    let yes = || json!({"approve": true, "reason": "supported", "severity":"critical"});
    let way = json!([{"way": "twice", "where": "a.ts:1", "closed": false}]);
    let shown = || no("incomplete", way.clone());
    let mut worse = json!({"approve": false, "reason": "regression", "summary": "worse"});
    worse["severity"] = json!("major");
    worse["differences"] = json!([{"where": "b.ts:1", "worse": true}]);
    let garbled = json!({"approve": false, "reason": "incomplete", "summary": ["x"], "ways": way});
    let stray = json!({"approve": false, "reason": "regression", "summary": "worse", "ways": []});
    let bare = json!({"approve": false, "reason": "regression", "summary": "debug prints"});
    let closed = json!([{"way": "twice", "where": "a.ts:1", "closed": true}]);
    let mut rare = vec![closed[0].clone(); 10];
    rare[0] = way[0].clone();
    let mut unproven = rare.clone();
    unproven[0]["where"] = json!(" ");
    vec![
        ([yes(), yes(), yes()], Ok(()), 3),
        (
            [yes(), no("overfit", json!(rare)), yes()],
            Err(("overfit", 1)),
            3,
        ),
        ([yes(), no("overfit", json!(unproven)), yes()], Ok(()), 4),
        ([yes(), yes(), yes()], Ok(()), 3),
        ([yes(), Value::Null, yes()], Ok(()), 5),
        ([yes(), shown(), yes()], Err(("incomplete", 1)), 3),
        ([yes(), no("incomplete", closed.clone()), yes()], Ok(()), 4),
        ([yes(), no("regression", way.clone()), yes()], Ok(()), 4),
        ([worse.clone(), shown(), yes()], Err(("regression", 2)), 3),
        (
            [worse.clone(), garbled.clone(), yes()],
            Err(("regression", 1)),
            3,
        ),
        ([garbled.clone(), shown(), yes()], Err(("incomplete", 1)), 3),
        ([garbled.clone(), yes(), yes()], Ok(()), 5),
        ([yes(), garbled, yes()], Ok(()), 5),
        ([stray, yes(), yes()], Err(("regression", 1)), 3),
        ([yes(), bare, yes()], Ok(()), 4),
        ([yes(), yes(), shown()], Err(("incomplete", 1)), 3),
        ([yes(), yes(), no("incomplete", closed.clone())], Ok(()), 4),
        ([yes(), yes(), no("regression", way.clone())], Ok(()), 4),
    ]
}

fn twice(plan: &Plan, snap: &Snapshot) -> Result<()> {
    let review = proposal(snap, None)?;
    assert!(!review.asks_twice(Some(2)));
    assert!(proposal(snap, Some(Severity::High))?.asks_twice(Some(1)));
    let mut lead = String::new();
    for (answers, end, votes) in cases() {
        let (asks, heard) = std::sync::mpsc::sync_channel(8);
        let model = Twice {
            answers,
            asks,
            lead: lead.clone(),
        };
        let sandbox = Disposable::new(sample(Runtime::Bun))?;
        let mut team = Team { model, sandbox };
        let mut sheet = symbiote_engine::Sheet {
            asks_twice: true,
            ..Default::default()
        };
        let reply = team.execute(&review, plan, snap, &mut sheet)?;
        drop(team);
        let asked: Vec<_> = heard.iter().collect();
        assert!(sheet.meter.severity.is_none());
        assert!(sheet.meter.calls.iter().all(|call| call.summary.is_none()));
        assert!(reply == Reply::Review(end.is_ok()), "{end:?}: {asked:?}");
        assert_eq!(asked.len(), votes, "{end:?}: {asked:?}");
        let by = |nr| {
            let own = asked.iter().filter(move |(is, _)| *is == Some(nr));
            Vec::from_iter(own.map(|(_, by)| by.clone()))
        };
        if lead.is_empty() {
            lead = by(0).concat();
            continue;
        }
        assert_eq!([by(0), by(1)], [[lead.clone()], [lead.clone()]]);
        assert_eq!(
            by(2).len(),
            1 + votes / 5,
            "the second reviewer had another question"
        );
        let marked = sheet.meter.calls.iter().filter(|call| {
            matches!(
                call.reason.as_deref(),
                Some("approved" | "rejected" | "invalid_vote")
            )
        });
        let mut marked = Vec::from_iter(marked.map(|call| call.model.as_deref()));
        let count = marked.len();
        assert!((2..votes).contains(&count));
        marked.sort_unstable();
        marked.dedup();
        assert_eq!(marked.len(), count, "one reviewer voted twice");
        if let Err((reason, told)) = end {
            assert_eq!(sheet.meter.reason.as_deref(), Some(reason));
            let correction = sheet.correction.context("no word for the writer")?;
            let said = correction["review_summary"][0]
                .as_str()
                .context("no words")?;
            assert_eq!(said.split(" | ").count(), told, "{said}");
            let found = json!(sheet.shown.get(&0).map(|shown| &shown.found));
            let is_both = ["a.ts:1", "b.ts:1"].map(|place| found.to_string().contains(place));
            assert!(told < 2 || is_both == [true; 2], "{found}");
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Twice {
    answers: [Value; 3],
    asks: std::sync::mpsc::SyncSender<(Option<usize>, String)>,
    lead: String,
}

impl Model for Twice {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id.to_owned();
        let has = |words| {
            input
                .messages
                .iter()
                .any(|said| json!(said).to_string().contains(words))
        };
        let is_open = has("still happen with this patch?");
        if is_open {
            assert!(has("put a proven open way first"));
            assert!(!has("the likeliest first"));
        }
        let is_first = voter == self.lead;
        let is_lead = is_first || self.lead.is_empty();
        let nr = (is_lead && has("works less well with it?")).then_some(0);
        let nr = nr.or(is_open.then_some(2 - usize::from(is_first)));
        self.asks.send((nr, voter))?;
        let vote = match nr {
            Some(nr) => self.answers[nr].clone(),
            None => json!({"approve": true, "reason": "supported", "summary": "fine"}),
        };
        ensure!(!vote.is_null(), "Boundless HTTP 502");
        let usage = json!({"input_tokens":10,"output_tokens":5});
        model::scripted(input, |_| Ok(metered_response(vote, usage)))
    }
}

#[derive(Default)]
struct Seated {
    silent: Option<usize>,
    cut_off: Option<usize>,
    refuses: Option<(usize, &'static str)>,
    asked: Vec<String>,
}

impl Model for Seated {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let voter = input.profile.id;
        let nr = self.asked.len();
        self.asked.push(voter.to_owned());
        if Some(nr) == self.cut_off {
            return Err(BudgetStop("inference limit").into());
        }
        ensure!(Some(nr) != self.silent, "Boundless HTTP 502");
        let refusal = self.refuses.filter(|(at, _)| *at == nr);
        let reason = refusal.map_or("supported", |(_, reason)| reason);
        let mut vote = json!({"approve": refusal.is_none(), "reason": reason, "summary": "x"});
        if self.refuses == Some((0, "regression")) {
            if nr == 1 {
                vote["severity"] = json!("low");
            }
        } else {
            vote["severity"] = json!("major");
        }
        let usage = json!({"input_tokens":10,"output_tokens":5});
        model::scripted(input, |_| Ok(metered_response(vote, usage)))
    }
}

fn interrupted_panel(
    mut model: ParallelPanelModel,
    plan: &Plan,
    snap: &Snapshot,
    review: &Step,
) -> Result<()> {
    for faults in [Faults::First, Faults::Both] {
        model.faults = faults;
        let mut team = Team {
            model: model.clone(),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut sheet = symbiote_engine::Sheet::default();
        let fault = team
            .execute(review, plan, snap, &mut sheet)
            .expect_err("lost budget stop during parallel vote");
        assert!(fault.is::<BudgetStop>());
        assert_eq!(sheet.meter.calls.len(), 2);
        let stopped = &sheet.meter.calls[0];
        assert_eq!(stopped.model.as_deref(), Some("amazon/ergo"));
        assert_eq!(stopped.reason.as_deref(), Some("provider_failure"));
        let sibling = &sheet.meter.calls[1];
        assert_eq!(sibling.model.as_deref(), Some(GLM));
        if matches!(faults, Faults::First) {
            assert_eq!(sibling.input_tokens, Some(100));
            assert_eq!(sibling.output_tokens, Some(20));
            assert!(sibling.estimated_nano_usd.is_some());
        } else {
            assert_eq!(sibling.reason.as_deref(), Some("provider_failure"));
            assert!(sibling.estimated_nano_usd.is_none());
        }
    }
    model.faults = Faults::Garbled;
    let mut team = Team {
        model,
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    assert!(team.execute(review, plan, snap, &mut sheet)? == Reply::Review(true));
    let votes = sheet.meter.calls.iter().map(|call| call.reason.as_deref());
    let expected = ["approved", "invalid_vote", "rejected", "approved"].map(Some);
    assert!(votes.eq(expected), "one reviewer decided alone");
    let replaced = sheet.meter.calls.iter().map(|call| &call.instead_of);
    let expected = [None, None, Some(GLM.to_owned()), None];
    assert!(
        replaced.eq(&expected),
        "not every stand-in, or not only they"
    );
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Faults {
    None,
    Refuse(&'static str),
    Garbled,
    First,
    Both,
}

#[derive(Clone)]
struct ParallelPanelModel {
    faults: Faults,
    parallel_used: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    repair_model: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Model for ParallelPanelModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let model = request["model"].as_str().unwrap_or("");
            match (self.faults, model) {
                (Faults::First | Faults::Both, ERGO) | (Faults::Both, GLM) => {
                    return Err(BudgetStop("inference limit").into());
                }
                _ => {}
            }
            let stage_txt = request["messages"][2]["content"].as_str().unwrap_or("");
            let stage_val: Value = serde_json::from_str(stage_txt).unwrap_or(Value::Null);
            let instr = stage_val["instructions"].as_str().unwrap_or("");
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if let Faults::Refuse(reason) = self.faults {
                let changes = instr.contains("works less well with it?");
                assert_ne!(changes, instr.contains("still happen with this patch?"));
                let refuses = model == GLM && changes == (reason == "regression");
                let reason = if refuses { reason } else { "supported" };
                let ways = json!([{"way":"retry","where":"a.ts:1","closed":false}]);
                let vote = json!({"approve":!refuses,"reason":reason,"summary":reason,"ways":ways});
                return Ok(metered_response(vote, usage));
            }
            if instr.contains("Fix the single proven bug at its root cause") {
                if model == "amazon/ergo" {
                    self.repair_model
                        .store(1, std::sync::atomic::Ordering::SeqCst);
                }
                return Ok(metered_response(
                    edits(&[["src/server/a.ts", "b(n) + c(n)", "b(n) + c(n)"]]),
                    usage,
                ));
            }
            let garbled = matches!(self.faults, Faults::Garbled);
            let reviewing = instr.contains("PROPOSED REPLACEMENTS");
            if reviewing {
                assert!(instr.contains("Rate the original bug"));
                assert!(instr.contains("regardless of likelihood"));
            }
            let refuses = if reviewing { GLM } else { ERGO };
            let last = if garbled { DEEPSEEK } else { KIMI };
            assert_eq!(
                stage_val.get("dispute").is_some(),
                model == last,
                "only the tie-breaker hears of the dispute"
            );
            assert!(!stage_val["evidence"].to_string().contains("severity"));
            assert!(!stage_val["dispute"].to_string().contains("severity"));
            let mut reply = if model == refuses || garbled && model == KIMI {
                let is_vote = !garbled || model == KIMI;
                let reason = ["unsure", "ambiguous"][usize::from(is_vote)];
                json!({"approve": false, "reason": reason, "summary": "unclear"})
            } else {
                let rule = "retry_race";
                json!({"approve":true,"reason":"supported","summary":"a race","rule_id":rule})
            };
            let grade = if model == refuses {
                "low"
            } else if model == last {
                "major"
            } else {
                "high"
            };
            reply["severity"] = json!(grade);
            Ok(metered_response(reply, usage))
        })
    }

    fn run_parallel<T: Send>(
        &mut self,
        first: impl FnOnce(&mut Self) -> Result<T> + Send,
        second: impl FnOnce(&mut Self) -> Result<T> + Send,
    ) -> (Result<T>, Option<Result<T>>) {
        self.parallel_used
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut left = self.clone();
        let mut right = self.clone();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(move || first(&mut left));
            let h2 = scope.spawn(move || second(&mut right));
            let r1 = h1
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("stopped")));
            let r2 = h2
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("stopped")));
            (r1, Some(r2))
        })
    }
}

fn billed(plan: &Plan, snap: &Snapshot, judge: &Step) -> Result<()> {
    let mut team = Team {
        model: Billed::default(),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(judge, plan, snap, &mut sheet)?;
    assert!(reply == Reply::Judge(true));
    let [failed, oversized, invalid, heard] = &sheet.meter.calls[..] else {
        bail!("wrong calls after three lost votes");
    };
    for call in [failed, oversized, invalid] {
        assert_eq!(call.reason.as_deref(), Some("provider_failure"));
        assert!(call.finish_reason.is_none());
    }
    let mut pairs = sheet.meter.calls.windows(2);
    let is_named = pairs.all(|pair| pair[1].instead_of == pair[0].model);
    assert!(is_named, "a nameless stand-in");
    assert_eq!(failed.input_tokens, Some(40));
    assert_eq!(failed.output_tokens, Some(2));
    assert_eq!(failed.estimated_nano_usd, Some(4_500), "lost its price");
    assert_eq!(oversized.reported_usd, Some(0.125));
    assert!(invalid.reported_usd.is_none(), "booked a cost of NaN");
    assert_eq!(heard.finish_reason.as_deref(), Some("stop"));
    assert_eq!(heard.reported_usd, Some(0.0));
    Ok(())
}

#[derive(Default)]
struct Billed {
    calls: u32,
    failed: Option<Usage>,
}

impl Model for Billed {
    fn complete(&mut self, _: Request<'_>) -> Result<Response> {
        self.calls += 1;
        let mut text = r#"{"approve":true,"reason":"supported"}"#.to_owned();
        let mut usage = Usage {
            input_tokens: Some(40),
            output_tokens: Some(2),
            ..Default::default()
        };
        match self.calls {
            1 => {
                usage.estimated_nano_usd = Some(4_500);
                self.failed = Some(usage);
                bail!("malformed response after billing")
            }
            2 => {
                usage.reported_usd = Some(0.125);
                text = "x".repeat(symbiote_providers::model::REPLY_BYTES_MAX as usize + 1);
            }
            3 => usage.reported_usd = Some(f64::NAN),
            _ => usage.reported_usd = Some(0.0),
        }
        Ok(Response {
            text,
            finish: Finish::Stop,
            usage,
            ..Default::default()
        })
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        self.failed.take()
    }
}
