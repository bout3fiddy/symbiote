use super::*;
use symbiote_engine::BudgetStop;
use symbiote_providers::catalog::{ERGO, FIXER, HUNTER, SECOND};

pub(super) fn efficiency_pool_and_panel_replay() -> Result<()> {
    let dir = tempdir()?;

    install_panel_project(dir.path())?;
    let repo = fixture_repo(dir.path())?;
    let mut st = repo.state()?;
    st.sibling_seeds.push(symbiote_engine::SiblingSeed {
        source_target: "src/server/a.ts".into(),
        title: "retry race".into(),
        rule_id: Some("retry_race".into()),
        summary: Some("preserve retry state".into()),
        lens: symbiote_core::Lens::Break,
        symbols: vec!["session".into(), "journal_retry".into()],
    });
    fs::create_dir_all(&repo.state_dir)?;
    symbiote_engine::atomic(&repo.state_dir, "policy.json", br#"{"max_files":6}"#)?;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st)?)?;

    check_siblings(&repo)?;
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

    panel_repair(&plan, &snap)
}

fn install_panel_project(root: &Path) -> Result<()> {
    fs::write(
        root.join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::create_dir_all(root.join("src/server"))?;
    fs::create_dir_all(root.join("src/client"))?;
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
    fs::write(
        root.join("src/client/one_sym.ts"),
        "export function view(session: string) { return session }\n",
    )?;
    fs::write(
        root.join("src/client/two_sym.ts"),
        "export function view(session: string, journal_retry: \
            Set<string>) { return journal_retry.has(session) }\n",
    )?;

    Ok(())
}

fn check_siblings(repo: &Repo) -> Result<()> {
    let p_one = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/client/one_sym.ts",
        None,
        None,
    )?;
    assert!(
        p_one.advice.sibling_seed.is_none(),
        "single generic symbol leaked sibling_seed across directories"
    );
    let p_two = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/client/two_sym.ts",
        None,
        None,
    )?;
    assert!(
        p_two
            .advice
            .sibling_seed
            .as_ref()
            .is_some_and(|s| s.source_target == "src/server/a.ts"),
        "two shared symbols failed to attach cross-directory sibling_seed"
    );

    Ok(())
}

fn panel_repair(plan: &Plan, snap: &Snapshot) -> Result<()> {
    let par_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let glm_repair = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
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
            existing: None,
            kind: None,
            severity: None,
            claim: None,
            evidence: None,
        },
        failure: "t: Expected: 2 | Received: 1".into(),
        judge_reasons: vec![],
    };
    let mut jmeter = symbiote_engine::Meter::default();
    let jreply = team.execute(
        &symbiote_core::Step::Judge(proof.clone()),
        plan,
        snap,
        &mut jmeter,
    )?;
    assert!(jreply == symbiote_core::Reply::Judge(true));
    assert_eq!(
        jmeter.calls.len(),
        3,
        "a refused claim needs a second and third judge"
    );
    let asked = jmeter.calls.iter().filter_map(|call| call.model.as_deref());
    assert!(asked.eq([HUNTER, FIXER, ERGO]), "the wrong judges");
    assert_eq!(par_count.load(std::sync::atomic::Ordering::SeqCst), 0);
    let review = Step::Review(symbiote_core::Candidate {
        proof: proof.clone(),
        edit: serde_json::from_value(edits(&[["src/server/a.ts", "b(n) + c(n)", "b(n)"]]))?,
    });
    let mut vmeter = symbiote_engine::Meter::default();
    let vreply = team.execute(&review, plan, snap, &mut vmeter)?;
    assert!(vreply == Reply::Review(true));
    assert_eq!(par_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    let asked = vmeter.calls.iter().filter_map(|call| call.model.as_deref());
    assert!(
        asked.eq([ERGO, SECOND, HUNTER]),
        "the strict reviewers go first"
    );
    interrupted_panel(team.model.clone(), plan, snap, &review)?;
    let judge = Step::Judge(proof.clone());
    resting_panel(team.model.clone(), plan, snap, [&judge, &review])?;
    let mut rmeter = symbiote_engine::Meter::default();
    let repair = team.execute(&Step::Repair(proof), plan, snap, &mut rmeter)?;
    assert!(matches!(repair, Reply::Repair(_)));
    assert!(glm_repair.load(std::sync::atomic::Ordering::SeqCst) == 1);
    assert!(
        rmeter.model.as_deref() == Some("amazon/ergo"),
        "wrong first writer: {:?}",
        rmeter.model
    );

    Ok(())
}

fn interrupted_panel(
    mut model: ParallelPanelModel,
    plan: &Plan,
    snap: &Snapshot,
    review: &Step,
) -> Result<()> {
    for faults in [Faults::FirstUnknown, Faults::BudgetThenUnknown] {
        model.faults = faults;
        let mut team = Team {
            model: model.clone(),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut meter = symbiote_engine::Meter::default();
        let fault = team
            .execute(review, plan, snap, &mut meter)
            .expect_err("lost budget stop during parallel vote");
        assert!(fault.is::<BudgetStop>());
        assert!(BudgetStop::is_unknown(&fault));
        assert_eq!(meter.calls.len(), 2);
        let stopped = &meter.calls[0];
        assert_eq!(stopped.model.as_deref(), Some("amazon/ergo"));
        assert_eq!(stopped.reason.as_deref(), Some("provider_failure"));
        let sibling = &meter.calls[1];
        assert_eq!(sibling.model.as_deref(), Some(SECOND));
        if matches!(faults, Faults::FirstUnknown) {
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
    let mut meter = symbiote_engine::Meter::default();
    assert!(team.execute(review, plan, snap, &mut meter)? == Reply::Review(true));
    let votes = meter.calls.iter().map(|call| call.reason.as_deref());
    let expected = ["approved", "invalid_vote", "approved"].map(Some);
    assert!(votes.eq(expected), "one reviewer decided alone");
    Ok(())
}

fn resting_panel(
    mut model: ParallelPanelModel,
    plan: &Plan,
    snap: &Snapshot,
    steps: [&Step; 2],
) -> Result<()> {
    for (resting, judge, reviewers) in [
        (&[FIXER][..], HUNTER, [ERGO, SECOND]),
        (&[SECOND], HUNTER, [ERGO, HUNTER]),
        (&[SECOND, HUNTER], FIXER, [ERGO, FIXER]),
        (&[FIXER, SECOND, HUNTER], ERGO, [ERGO, SECOND]),
    ] {
        model.faults = Faults::Resting(resting);
        let mut team = Team {
            model: model.clone(),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        for (step, voters) in steps.into_iter().zip([&[judge][..], &reviewers]) {
            let mut meter = symbiote_engine::Meter::default();
            team.execute(step, plan, snap, &mut meter)?;
            let asked = meter.calls.iter().filter_map(|call| call.model.as_deref());
            assert!(asked.eq(voters.iter().copied()), "asked a resting voter");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Faults {
    None,
    Resting(&'static [&'static str]),
    Garbled,
    FirstUnknown,
    BudgetThenUnknown,
}

#[derive(Clone)]
struct ParallelPanelModel {
    faults: Faults,
    parallel_used: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    repair_model: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Model for ParallelPanelModel {
    fn is_resting(&self, model: &str) -> bool {
        matches!(self.faults, Faults::Resting(models) if models.contains(&model))
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let model = request["model"].as_str().unwrap_or("");
            match (self.faults, model) {
                (Faults::FirstUnknown, ERGO) | (Faults::BudgetThenUnknown, SECOND) => {
                    return Err(BudgetStop::unknown());
                }
                (Faults::BudgetThenUnknown, "amazon/ergo") => {
                    return Err(BudgetStop("inference limit").into());
                }
                _ => {}
            }
            let stage_txt = request["messages"][2]["content"].as_str().unwrap_or("");
            let stage_val: Value = serde_json::from_str(stage_txt).unwrap_or(Value::Null);
            let instr = stage_val["instructions"].as_str().unwrap_or("");
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if instr.contains("Fix ONLY the single proven") {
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
            let agreed = matches!(self.faults, Faults::Resting(_));
            let reviewing = instr.contains("PROPOSED REPLACEMENTS");
            let (refuses, decides) = if reviewing {
                (SECOND, HUNTER)
            } else {
                (HUNTER, ERGO)
            };
            assert_eq!(
                stage_val.get("dispute").is_some(),
                self.faults == Faults::None && model == decides,
                "only the tie-breaker hears of the dispute"
            );
            let reply = if !agreed && model == refuses {
                let reason = if garbled { "unsure" } else { "ambiguous" };
                json!({"approve": false, "reason": reason, "summary": "unclear"})
            } else {
                json!({"approve": true, "reason": "supported", "summary": "verified race"})
            };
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
