use super::*;
use crate::fixture::Case as _;
use symbiote_core::{Claim, FindingKind};
use symbiote_engine::line::{Body, Bug, Draft};
use symbiote_engine::{BudgetStop, now_ms};
use symbiote_providers::Updating;
use symbiote_providers::boundless::{decode, encode};

#[derive(Clone, Copy, PartialEq)]
enum Says {
    Cut,
    Yes,
    No,
}

#[derive(Clone)]
struct Reviewer {
    says: Says,
    asked: usize,
}

impl Model for Reviewer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        self.asked += 1;
        assert!(self.asked < 64, "the reviewers never finished");
        let request = encode(input)?;
        let text = request.to_string();
        for told in ["stops working with this version", "GHSA-zod", "4.6.6"] {
            assert!(text.contains(told), "a reviewer was not told {told}");
        }
        assert!(!text.contains("RAW PROPOSED"), "asked about a model's fix");
        if self.says == Says::Cut {
            return Err(BudgetStop("paused").into());
        }
        let messages = request["messages"].as_array().context("no messages")?;
        let ran = messages.iter().filter(|one| one["role"] == "tool");
        let ran: String = ran.filter_map(|one| one["content"].as_str()).collect();
        if ran.is_empty() {
            let look = json!({"command": "cat node_modules/zod/package.json"});
            return decode(input.profile, response(look));
        }
        assert!(ran.contains("4.6.6"), "not the installed copy: {ran}");
        let approve = self.says == Says::Yes;
        let reason = ["regression", "supported"][usize::from(approve)];
        let vote = json!({"approve": approve, "reason": reason, "summary": "a.ts:1"});
        decode(input.profile, response(vote))
    }
}

fn listed(repo: &Repo) -> Result<u64> {
    let mut source = Known(vec![CURED]);
    let ledger = scan(repo, &mut source, None, None, true)?;
    let update = choose(&ledger, "GHSA-zod", HERE)?;
    let title = format!("Update {} to {}", update.package, update.to);
    let claim = Claim {
        title: title.clone(),
        probe: format!("npm {} {} -> {}", update.package, update.from, update.to),
        kind: Some(FindingKind::Security),
        ..Claim::default()
    };
    repo.add_row(&Draft {
        parent: None,
        words: title,
        body: Body::Bug(Bug {
            target: Some(update.manifest.clone()),
            runtime: Some(Runtime::Bun),
            claim: Some(claim),
            update: Some(Box::new(update)),
            ..Bug::default()
        }),
        added_by: "symbiote".into(),
        run: None,
    })
}

fn worked(repo: &Repo, says: Says) -> Result<symbiote_engine::Record> {
    let mut team = Updating {
        team: Team {
            model: Reviewer { says, asked: 0 },
            sandbox: Local(&REGISTRY),
        },
        source: Known(vec![CURED]),
    };
    let mut ignored = |_| {};
    let mut controller = intent::controller(repo, &mut ignored);
    let run = controller.round(&mut team)?.context("no round")?;
    assert_eq!(run.ticket.target, "package.json");
    assert_eq!(says == Says::Cut, run.outcome == Outcome::Interrupted);
    Ok(run)
}

fn stages(repo: &Repo, id: u64) -> Result<Vec<String>> {
    let run = repo.inspect(id, false)?;
    let stages = run["stages"].as_array().context("no stages")?;
    let results = stages.iter().map(|stage| stage["result"].as_str());
    Ok(results.flatten().map(str::to_owned).collect())
}

fn sealed(repo: &Repo) -> Result<()> {
    let row = listed(repo)?;
    let cut = worked(repo, Says::Cut)?;
    wake(repo)?;
    let run = worked(repo, Says::Yes)?;
    assert_eq!(run.ticket.id, cut.ticket.id, "the run started again");
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    let due = ["resolved", "passed", "approved", "completed"];
    assert_eq!(stages(repo, id)?, due);
    let proof = repo.inspect(id, true)?["evidence"]["candidate"]["proof"].clone();
    let change = &proof["update"];
    assert_eq!(change["update"]["ids"], json!(["GHSA-zod"]));
    assert_eq!(change["integrity"], "sha512-new");
    assert_eq!(change["published"], "2026-01-01T00:00:00Z");
    assert_ne!(change["before"], change["after"]);
    let review = repo.review(id)?;
    assert_eq!(review["proposals_only"], false, "{review}");
    let next = repo.next(now_ms()?)?.context("nothing waits")?;
    assert_eq!(next["clean_suite"], true);
    let files = repo.git(&["diff", "--name-only", "HEAD", commit(&next)?])?;
    assert_eq!(files, "bun.lock\npackage.json");
    repo.git(&["merge", "-q", "--ff-only", commit(&next)?])?;
    let merged = repo.git(&["rev-parse", "HEAD"])?;
    repo.done(
        id,
        next["claim"].as_u64().map(|claim| claim as u32),
        Some(&merged),
        None,
    )?;
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    assert!(lock.contains("zod@4.6.6\", \"http://registry.local"));
    assert_eq!(repo.above(row)?[0].outcome, Some(Outcome::Landed));
    Ok(())
}

fn commit(next: &Value) -> Result<&str> {
    let commit = next["proposal"]["commit"].as_str().context("no commit")?;
    assert!(!commit.is_empty());
    assert!(commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
    Ok(commit)
}

fn turned_down(case: Case, says: Says, end: Outcome, due: &[&str]) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    let row = listed(&repo)?;
    let run = worked(&repo, says)?;
    assert_eq!(run.outcome, end);
    assert_eq!(stages(&repo, run.ticket.id)?, due, "handed to a writer");
    assert!(repo.approvals()?.is_empty());
    let row = repo.above(row)?.swap_remove(0);
    assert!(row.bug()?.claim.is_some() && row.bug()?.update.is_some());
    Ok(())
}

pub(in super::super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    sealed(&project(dir.path(), PLAIN)?)?;
    let broken = Case {
        tested: "4.3.6",
        ..PLAIN
    };
    let due = ["resolved", "checks_failed"];
    turned_down(broken, Says::Yes, Outcome::Regression, &due)?;
    let due = ["resolved", "passed", "rejected"];
    turned_down(PLAIN, Says::No, Outcome::Rejected, &due)
}
