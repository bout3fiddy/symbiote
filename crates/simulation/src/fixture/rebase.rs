use super::*;

mod gates;
mod interrupted;
mod parked;
mod queued;
mod unlocked;

const SETTLE_STEPS_MAX: usize = 5;
const REFUSAL: &str = "unit:\n(fail) short lines\nat /ci/work/other.test.ts:4:1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change {
    Disjoint,
    CatalogShift,
    Overlap,
    RejectedReview,
    RedMain,
    AlreadyFixed,
    Conflict,
}

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    interrupted::replay(case)?;
    gates::replay(case)?;
    moved_base(case)?;
    failing_verifier_skips_sandbox(case)?;
    refused(case, false)?;
    refused(case, true)?;
    parked::same_revision(case)?;
    queued::replay(case)?;
    unlocked::replay(case)
}

fn moved_base(case: Sample) -> Result<()> {
    for mode in [
        Change::Disjoint,
        Change::CatalogShift,
        Change::Overlap,
        Change::RejectedReview,
        Change::RedMain,
        Change::AlreadyFixed,
        Change::Conflict,
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let id = proposal(&repo, case, mode)?.ticket.id;
        let original = repo.inspect(id, false)?;
        advance(&repo, case, mode)?;
        if mode == Change::RedMain {
            parked::red_main(&repo, id, case)?;
            continue;
        }
        let moved_head = repo.base()?.head;
        let mut host = MemHost {
            main: moved_head.clone(),
            ..Default::default()
        };
        let mut rebaser = RebaseProbe::new(case, mode.verdict())?;
        let first = repo.accept_with(id, || Ok(&mut host), Some(&mut rebaser))?;
        if matches!(mode, Change::AlreadyFixed | Change::Conflict) {
            assert!(first["outcome"] == "stale");
            assert!(host.merges == 0, "{mode:?} should close stale: {first}");
            parked::check_reopened(&repo, id)?;
            continue;
        }
        assert_eq!(rebaser.verify_calls, 1);
        assert_eq!(rebaser.verify_fast, Some(true));
        check_history(&repo, id, mode, &original, rebaser.inner.model.reviews)?;
        if mode == Change::RejectedReview {
            assert_eq!(host.merges, 0);
            assert!(host.branch.is_none());
            assert_eq!(first["outcome"], "rejected");
            parked::check_reopened(&repo, id)?;
            continue;
        }
        assert_eq!(first["pending"]["base"], moved_head);
        assert_eq!(first["pending"]["phase"], "preparing");
        let mut settled = first;
        for _ in 0..SETTLE_STEPS_MAX {
            if settled.get("outcome").is_some() {
                break;
            }
            settled = repo.accept_with(id, || Ok(&mut host), Some(&mut rebaser))?;
        }
        assert_eq!(rebaser.verify_calls, 1);
        if mode == Change::Disjoint {
            assert_eq!(verifier_calls(&repo)?, 1);
        }
        assert!(settled["outcome"] == "landed");
        assert!(host.merges == 1);
        assert!(host.branch.is_none());
        assert!(
            host.deletes >= 1,
            "{mode:?} rebase failed to land or clean temp branch: {settled}"
        );
    }
    Ok(())
}

fn failing_verifier_skips_sandbox(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    let branches_before = repo.git(&["branch", "--list", "symbiote/*"])?;
    advance(&repo, case, Change::Disjoint)?;
    fs::write(repo.state_dir.join("fail-verify"), "1")?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut rebaser = RebaseProbe::new(case, Verdict::Approve)?;
    let error = repo
        .accept_with(id, || Ok(&mut host), Some(&mut rebaser))
        .expect_err("failing project verifier");
    assert!(error.to_string().contains("project verification failed"));
    assert_eq!(verifier_calls(&repo)?, 1);
    assert_eq!(rebaser.dispatches, 0);
    assert!(host.branch.is_none());
    assert!(repo.inspect(id, false)?.get("prior_attempts").is_none());
    assert_eq!(
        repo.git(&["branch", "--list", "symbiote/*"])?,
        branches_before
    );
    fs::remove_file(repo.state_dir.join("fail-verify"))?;
    let retry = repo.accept_with(id, || Ok(&mut host), Some(&mut rebaser))?;
    assert_eq!(retry["pending"]["phase"], "preparing");
    assert_eq!(rebaser.dispatches, 2);
    let trees = fixture_text(repo.state_dir.join("verify-count"))?;
    let job = repo.state()?.delivery.context("missing retry")?;
    let tree = job.verified_tree().context("unverified retry")?;
    assert_eq!(trees.lines().collect::<Vec<_>>(), [tree; 2]);
    Ok(())
}

fn refused(case: Sample, moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    if moved {
        advance(&repo, case, Change::Disjoint)?;
    }
    fs::write(repo.state_dir.join("reject-verify"), "1")?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut rebaser = RebaseProbe::new(case, Verdict::Approve)?;
    let mut closed = repo.accept_with(id, || Ok(&mut host), Some(&mut rebaser))?;
    if !moved {
        assert!(host.branch.is_some(), "verified before publishing");
        closed = repo.accept_with(id, || Ok(&mut host), Some(&mut rebaser))?;
    }
    assert_eq!(closed["outcome"], "stale");
    assert_eq!(rebaser.dispatches, 0);
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    parked::check_reopened(&repo, id)?;
    let state = repo.state()?;
    assert_eq!(
        state.proven[0].last_failure.as_deref(),
        Some("1.99 of 2 assertions")
    );
    Ok(())
}

fn check_history(
    repo: &Repo,
    id: u64,
    mode: Change,
    original: &Value,
    reviews: usize,
) -> Result<()> {
    let repeated_review = matches!(mode, Change::Overlap | Change::RejectedReview);
    assert_eq!(reviews, if repeated_review { 2 } else { 0 });
    let trace = repo.inspect(id, false)?;
    let history = trace["prior_attempts"]
        .as_array()
        .context("missing history")?;
    assert_eq!(history.len(), if repeated_review { 3 } else { 2 });
    assert_eq!(history[0]["action"], "prove");
    assert_eq!(history[1]["action"], "verify");
    if repeated_review {
        assert_eq!(history[2]["action"], "review");
        assert_eq!(
            history[2]["meter"]["calls"].as_array().map(Vec::len),
            Some(reviews)
        );
    }
    if mode == Change::RejectedReview {
        assert_eq!(history[2]["result"], "rejected");
        assert_eq!(trace["stages"], original["stages"]);
    } else {
        let stages = original["stages"]
            .as_array()
            .context("missing original evidence")?;
        for prior in history {
            assert!(stages.contains(prior), "superseded evidence was lost");
        }
    }
    let report = repo.report(1)?;
    assert_eq!(report["reproduced"], 1);
    assert_eq!(report["judge_approved"], 1);
    assert_eq!(report["stages"]["prove"]["attempts"], 2);
    assert_eq!(report["stages"]["verify"]["attempts"], 2);
    assert_eq!(
        report["stages"]["review"]["attempts"],
        if repeated_review { 2 } else { 1 }
    );
    Ok(())
}

fn proposal(repo: &Repo, case: Sample, mode: Change) -> Result<symbiote_engine::Record> {
    let pre = if mode == Change::Disjoint {
        counted_preflight(repo)?
    } else {
        crate::delivery::preflight(repo)?
    };
    let mut ctl = Controller {
        repo,
        options: Options {
            github: Some(pre),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = if mode == Change::CatalogShift {
        let mut team = Team {
            model: CatalogShiftModel { case, calls: 0 },
            sandbox: Disposable::new(case)?,
        };
        ctl.round(&mut team)?.context("missing candidate")?
    } else {
        ctl.round(&mut script(case)?)?
            .context("missing candidate")?
    };
    assert!(run.outcome == Outcome::Ready, "candidate not ready");

    Ok(run)
}

fn advance(repo: &Repo, case: Sample, mode: Change) -> Result<()> {
    match mode {
        Change::Disjoint | Change::CatalogShift => {
            fs::write(repo.root.join("other.ts"), "export const extra = 1\n")?;
            repo.git(&["add", "other.ts"])?;
        }
        Change::Overlap | Change::RejectedReview => {
            fs::write(
                repo.root.join("range.ts"),
                format!("export const unrelated = 1\n{}", case.source),
            )?;
            repo.git(&["add", "range.ts"])?;
        }
        Change::RedMain => {
            fs::write(
                repo.root.join("package.json"),
                r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
            )?;
            fs::write(
                repo.root.join("other.test.ts"),
                "import { test, expect } from 'bun:test'\n\
                test('pre-existing failure', () => expect(1).toBe(2))\n",
            )?;
            fs::write(
                repo.root.join("range.ts"),
                format!("export const unrelated = 1\n{}", case.source),
            )?;
            repo.git(&["add", "package.json", "other.test.ts", "range.ts"])?;
        }
        Change::AlreadyFixed => {
            fs::write(
                repo.root.join("range.ts"),
                case.source.replace(case.before, case.after),
            )?;
            repo.git(&["add", "range.ts"])?;
        }
        Change::Conflict => {
            fs::write(
                repo.root.join("range.ts"),
                "export const clampToMaximum = (n: number, limit: number) => (n \
                    > limit ? n : limit)\n",
            )?;
            repo.git(&["add", "range.ts"])?;
        }
    }
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        &format!("{mode:?}"),
    ])?;

    Ok(())
}

enum Verdict {
    Approve,
    Reject,
    Interrupted,
}

impl Change {
    fn verdict(self) -> Verdict {
        match self {
            Change::RejectedReview => Verdict::Reject,
            _ => Verdict::Approve,
        }
    }
}

struct RebaseProbe {
    dispatches: u32,
    inner: Team<ReviewCounter, Disposable>,
    verify_fast: Option<bool>,
    verify_calls: u32,
}

impl RebaseProbe {
    fn new(case: Sample, verdict: Verdict) -> Result<Self> {
        Ok(Self {
            inner: Team {
                model: ReviewCounter {
                    reviews: 0,
                    verdict,
                },
                sandbox: Disposable::new(case)?,
            },
            dispatches: 0,
            verify_calls: 0,
            verify_fast: None,
        })
    }
}

impl Workers for RebaseProbe {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        meter: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
        self.dispatches += 1;
        if matches!(step, Step::Verify(_)) {
            self.verify_fast = Some(meter.fast);
            self.verify_calls += 1;
        }
        self.inner.execute(step, plan, snapshot, meter)
    }
}

fn counted_preflight(repo: &Repo) -> Result<symbiote_engine::acceptance::Preflight> {
    const SCRIPT: &str = "cat >/dev/null\n\
        echo \"$1\" >> verify-count\n\
        test ! -f fail-verify || exit 1\n\
        test ! -f reject-verify || exec echo \"rejected\n1.99 of 2 assertions\"\n\
        printf \"verified\\n\"\n";
    const DIGEST: &str = "ddf91217883493fed0645256e22d1302aa652d0817bf27494a1be619f8f90584";
    crate::delivery::preflight(repo)?;
    fs::write(repo.state_dir.join("verify"), SCRIPT)?;
    let policy = repo.state_dir.join("github.json");
    let mut config: Value = serde_json::from_slice(&fixture_bytes(&policy)?)?;
    config["verifier_sha256"] = json!(DIGEST);
    fs::write(policy, serde_json::to_vec(&config)?)?;
    let mut remote = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    repo.github_ready(|| Ok(&mut remote))
}

fn verifier_calls(repo: &Repo) -> Result<usize> {
    Ok(fixture_text(repo.state_dir.join("verify-count"))?
        .lines()
        .count())
}

struct ReviewCounter {
    reviews: usize,
    verdict: Verdict,
}

impl Model for ReviewCounter {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |_q| {
            self.reviews += 1;
            assert!(self.reviews <= 2);
            let yes = json!({"approve":true,"reason":"supported"});
            match self.verdict {
                Verdict::Reject => Ok(response(
                    json!({"approve":false,"reason":"overfit","summary":"too narrow"}),
                )),
                Verdict::Approve => Ok(response(yes)),
                Verdict::Interrupted if self.reviews == 1 => Ok(metered_response(
                    yes,
                    json!({"input_tokens":100, "output_tokens":20, "cost_usd":interrupted::USD}),
                )),
                Verdict::Interrupted => Err(symbiote_engine::BudgetStop::unknown()),
            }
        })
    }
}

#[derive(Default)]
struct MemHost {
    main: String,
    branch: Option<(String, String)>,
    candidate: String,
    red: bool,
    main_running: bool,
    failures: u32,
    denied: bool,
    reruns: u32,
    merges: u32,
    deletes: u32,
}

impl symbiote_engine::acceptance::Remote for &mut MemHost {
    fn current(&mut self, _: &symbiote_engine::acceptance::Policy) -> Result<String> {
        Ok(self.main.clone())
    }
    fn stage(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        bundle: &symbiote_engine::acceptance::Bundle,
    ) -> Result<String> {
        ensure!(bundle.ticket.base.head == self.main);
        let sha = bundle
            .ticket
            .proposal
            .as_ref()
            .context("missing proposal")?
            .commit
            .clone();
        let again = self.candidate == sha;
        self.failures -= u32::from(again);
        self.candidate = if again { "f".repeat(40) } else { sha };
        Ok(self.candidate.clone())
    }
    fn publish(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
        head: &str,
    ) -> Result<()> {
        assert!(self.branch.is_none());
        self.branch = Some((name.to_owned(), head.to_owned()));
        Ok(())
    }
    fn branch(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
    ) -> Result<Option<String>> {
        let found = self.branch.as_ref().filter(|(open, _)| open == name);
        Ok(found.map(|(_, head)| head.clone()))
    }
    fn checks(
        &mut self,
        policy: &symbiote_engine::acceptance::Policy,
        branch: &str,
        _: &str,
    ) -> Result<symbiote_core::accept::Gate> {
        Ok(if self.red {
            symbiote_core::accept::Gate::Failed
        } else if self.main_running && branch == policy.branch {
            symbiote_core::accept::Gate::Running
        } else if self.failures > 0 && (branch == policy.branch) == (self.merges > 0) {
            symbiote_core::accept::Gate::Failed
        } else {
            symbiote_core::accept::Gate::Passed
        })
    }
    fn verify(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        head: &str,
        _: &str,
        base: &str,
    ) -> Result<()> {
        ensure!(self.candidate == head && self.main == base);
        Ok(())
    }
    fn contains(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        _: &str,
        _: &str,
    ) -> Result<bool> {
        Ok(self.merges > 0)
    }
    fn merge(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        head: &str,
    ) -> Result<symbiote_core::accept::Merge> {
        self.merges += 1;
        self.main = head.to_owned();
        Ok(symbiote_core::accept::Merge::Confirmed)
    }
    fn rerun(&mut self, _: &symbiote_engine::acceptance::Policy, _: &str, _: &str) -> Result<bool> {
        self.reruns += 1;
        let allowed = !self.denied && self.reruns == 1;
        self.failures = self.failures.saturating_sub(allowed.into());
        Ok(allowed)
    }
    fn failure(
        &mut self,
        _: &symbiote_engine::acceptance::Policy,
        name: &str,
        head: &str,
    ) -> Result<Option<String>> {
        let open = Some((name.to_owned(), head.to_owned()));
        assert_eq!(self.branch, open, "asked about another fix");
        Ok(Some(REFUSAL.into()))
    }
    fn delete_branch(&mut self, _: &symbiote_engine::acceptance::Policy, name: &str) -> Result<()> {
        self.branch.take_if(|(open, _)| open == name);
        self.deletes += 1;
        Ok(())
    }
}

struct CatalogShiftModel {
    case: Sample,
    calls: usize,
}

impl Model for CatalogShiftModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let call = self.calls;
            self.calls += 1;
            let answer = match call {
                0 => {
                    json!({
                        "finding":{
                            "title": "clampToMaximum returns the larger input",
                            "kind": "security",
                            "severity": "high",
                            "claim": "exceeds upper bound",
                            "evidence": "range line 1",
                            "probe": self.case.probe
                        }
                    })
                }
                1 | 2 | 4 | 5 => json!({"approve":true,"reason":"supported"}),
                3 => {
                    let catalog = payload["catalog"].as_array().context("missing catalog")?;
                    let slot = catalog
                        .iter()
                        .find(|entry| entry[1] == self.case.path)
                        .and_then(|entry| entry[0].as_u64())
                        .context("missing target in catalog")?;
                    json!({
                        "files": [{
                            "catalog_slot": slot,
                            "before": self.case.before,
                            "after": self.case.after
                        }]
                    })
                }
                _ => bail!("unexpected call {call}"),
            };
            Ok(response(answer))
        })
    }
}
