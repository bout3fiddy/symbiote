use super::*;
use crate::fixture::Case as _;
use crate::fixture::rebase::{MemHost, SETTLE_STEPS_MAX, deliver};
use symbiote_core::Severity;
use symbiote_engine::BudgetStop;
use symbiote_engine::line::Progress;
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
    let rows = looked(repo, &[CURED])?;
    let row = rows.first().context("no row")?;
    let claim = row.bug()?.claim.as_ref().context("no claim")?;
    assert_eq!(claim.title, "Update zod to 4.6.6");
    assert!(claim.severity >= Some(Severity::Low));
    Ok(row.id)
}

fn worked(repo: &Repo, says: Says, holes: &[Hole]) -> Result<symbiote_engine::Record> {
    let mut team = team(says, holes);
    let mut ignored = |_| {};
    let mut controller = intent::controller(repo, &mut ignored);
    let run = controller.round(&mut team)?.context("no round")?;
    assert_eq!(run.ticket.target, "package.json");
    Ok(run)
}

fn stages(repo: &Repo, id: u64) -> Result<Vec<String>> {
    let run = repo.inspect(id, false)?;
    let stages = run["stages"].as_array().context("no stages")?;
    let results = stages.iter().map(|stage| stage["result"].as_str());
    Ok(results.flatten().map(str::to_owned).collect())
}

fn configured(repo: &Repo) -> Result<()> {
    let checks = vec![["bun", "test"]; 8];
    let config = json!({"checks": checks, "guidance": {"max_files": 1}});
    fs::write(repo.root.join(".symbiote.json"), config.to_string())?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "config"])?;
    let lock = fs::metadata(repo.root.join("bun.lock"))?;
    assert!(lock.len() > 1024 * 1024);
    Ok(())
}

fn shut_out(repo: &Repo, id: u64) -> Result<()> {
    let policy = repo.state_dir.join("policy.json");
    fs::write(&policy, r#"{"exclude":["bun.lock"]}"#)?;
    let error = repo.review(id).err().context("delivered past the policy")?;
    assert!(format!("{error:#}").contains("policy"), "{error:#}");
    let here = repo.land_run(id).err().context("landed past the policy")?;
    assert!(format!("{here:#}").contains("policy"), "{here:#}");
    fs::remove_file(policy)?;
    Ok(())
}

fn sealed(repo: &Repo) -> Result<()> {
    configured(repo)?;
    let row = listed(repo)?;
    let cut = worked(repo, Says::Cut, &[CURED])?;
    assert_eq!(cut.outcome, Outcome::Interrupted);
    wake(repo)?;
    let run = worked(repo, Says::Yes, &[CURED])?;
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
    assert_eq!(change["resolved"].as_str().map(str::len), Some(64));
    shut_out(repo, id)?;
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
    assert!(lock.contains("zod@4.6.6\", \"\""));
    assert_eq!(repo.above(row)?[0].outcome, Some(Outcome::Landed));
    let error = repo.redo(id).err().context("redid an update")?;
    assert!(format!("{error:#}").contains("not redone"), "{error:#}");
    assert!(looked(repo, &[CURED])?.is_empty());
    repo.git(&["revert", "--no-edit", "HEAD"])?;
    touch(repo)?;
    assert!(looked(repo, &[CURED])?.is_empty(), "undid a reversal");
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
    let run = worked(&repo, says, &[CURED])?;
    assert_eq!(run.outcome, end, "{}", case.variant);
    assert_eq!(stages(&repo, run.ticket.id)?, due, "handed to a writer");
    assert!(repo.approvals()?.is_empty());
    assert_eq!(repo.above(row)?[0].outcome, Some(end), "left to try again");
    assert!(looked(&repo, &[CURED])?.is_empty(), "tried twice");
    fs::create_dir_all(repo.root.join("tool"))?;
    fs::write(repo.root.join("tool/go.sum"), "x.test/y v1.0.0 h1:z\n")?;
    repo.git(&["add", "-f", "tool"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "tool"])?;
    assert!(
        looked(&repo, &[CURED])?.is_empty(),
        "tried for another lock"
    );
    touch(&repo)?;
    let rows = looked(&repo, &[CURED])?;
    assert!(rows.first().is_some_and(|next| next.id != row));
    Ok(())
}

fn touch(repo: &Repo) -> Result<()> {
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    let touched = lock.replace("left@1.0.0", "left@1.0.1");
    assert_ne!(touched, lock);
    fs::write(repo.root.join("bun.lock"), touched)?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "touched"])?;
    Ok(())
}

fn kept_rows() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let two = [CURED, ("GHSA-two", "4.2.0", "4.6.6")];
    let row = looked(&repo, &two)?.swap_remove(0);
    let update = row.bug()?.update.clone().context("no update")?;
    assert_eq!(update.ids.len(), 2);
    touch(&repo)?;
    let renewed = looked(&repo, &[CURED])?.swap_remove(0);
    let next = renewed.bug()?.update.clone().context("no update")?;
    assert_eq!((renewed.id, next.ids.len()), (row.id, 1));
    assert_ne!(next.lock, update.lock);
    let again = again(&repo, &[])?.swap_remove(0);
    assert_eq!(again, renewed, "a cached look changed the row");
    assert!(looked(&repo, &[])?.is_empty(), "kept a closed hole");
    let row = listed(&repo)?;
    let cut = worked(&repo, Says::Cut, &[CURED])?;
    assert_eq!(cut.outcome, Outcome::Interrupted);
    let held = repo.above(row)?.swap_remove(0);
    assert_eq!(held.state, Progress::Taken);
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    fs::write(repo.root.join("bun.lock"), lock.replace("1.0.1", "1.0.2"))?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "moved"])?;
    assert_eq!(looked(&repo, &[CURED])?, [held], "replaced a taken row");
    Ok(())
}

fn waits(variant: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), Case { variant, ..PLAIN })?;
    let row = listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Interrupted, "{variant}");
    let row = repo.above(row)?.swap_remove(0);
    assert_eq!(row.outcome, None, "{variant} counted as an attempt");
    let is_late = row.after_ms > 30_000_000_000_000;
    assert_eq!(is_late, variant == "young", "{}", row.after_ms);
    Ok(())
}

const LATER: Hole = ("GHSA-zod", "4.0.0", "4.6.7");

fn retired() -> Result<()> {
    let dir = tempdir()?;
    let young = Case {
        variant: "young",
        ..PLAIN
    };
    let repo = project(dir.path(), young)?;
    let row = listed(&repo)?;
    worked(&repo, Says::Yes, &[CURED])?;
    let next = looked(&repo, &[LATER])?.swap_remove(0);
    assert!(next.id != row && next.after_ms == 0, "inherited the wait");
    let row = listed(&repo)?;
    worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(repo.above(row)?[0].outcome, None);
    assert!(looked(&repo, &[])?.is_empty(), "kept a young closed hole");
    let row = listed(&repo)?;
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    repo.refuse(row, ("not this one", false), unsent)?;
    assert_eq!(looked(&repo, &[LATER])?.len(), 1);
    assert!(looked(&repo, &[CURED])?.is_empty(), "kept a replaced row");
    Ok(())
}

fn survivors() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    looked(&repo, &[CURED, ("GHSA-two", "4.2.0", "4.6.6")])?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let proof = repo.inspect(run.ticket.id, true)?;
    let proof = &proof["evidence"]["candidate"]["proof"];
    assert_eq!(proof["update"]["update"]["ids"], json!(["GHSA-zod"]));
    Ok(())
}

fn refusal_kept() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let fix = repo.approvals()?.swap_remove(0);
    assert_eq!(looked(&repo, &[])?.len(), 1, "retired a waiting approval");
    let row = looked(&repo, &[LATER])?.swap_remove(0);
    let kept = row.bug()?.update.as_ref().context("no update")?;
    assert_eq!(kept.to, "4.6.6", "rewrote a row awaiting approval");
    assert_eq!(row.state, Progress::Taken);
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    repo.refuse(fix.id, ("not now", false), unsent)?;
    touch(&repo)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "asked again");
    Ok(())
}

fn moved(file: &str, change: fn(&str) -> String, end: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    crate::delivery::preflight(&repo)?;
    listed(&repo)?;
    let cut = worked(&repo, Says::Cut, &[CURED])?;
    wake(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.ticket.id, cut.ticket.id);
    let due = ["bun.lock", "package.json"].map(|path| {
        let at = format!("{}:{path}", run.ticket.proposal.as_ref()?.commit);
        repo.git(&["show", &at]).ok()
    });
    let text = fixture_text(repo.root.join(file)).unwrap_or_default();
    let next = change(&text);
    if next == text {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(repo.root.join(file), mode)?;
    }
    fs::write(repo.root.join(file), next)?;
    repo.git(&["add", "-f", file])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "moved"])?;
    let main = repo.base()?.head;
    let mut host = MemHost::at(main.clone());
    let mut team = team(Says::Yes, &[]);
    let mut told = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        if told["outcome"].is_string() {
            break;
        }
        told = deliver(&repo, run.ticket.id, &mut host, &mut team)?;
    }
    assert_eq!(told["outcome"], end, "{file}: {told}");
    assert_eq!(team.team.model.asked, 0, "asked about it again");
    let is_again = !looked(&repo, &[CURED])?.is_empty();
    assert_eq!(is_again, end == "stale", "{file}");
    let Some(merged) = host.merged.first() else {
        assert_ne!(end, "landed");
        return Ok(());
    };
    let changed = repo.git(&["diff", "--name-only", &main, merged])?;
    assert_eq!(changed, "bun.lock\npackage.json");
    for (path, due) in ["bun.lock", "package.json"].into_iter().zip(due) {
        assert_eq!(repo.git(&["show", &format!("{merged}:{path}")]).ok(), due);
    }
    Ok(())
}

fn team(says: Says, holes: &[Hole]) -> Updating<Reviewer, Local, Known> {
    Updating {
        team: Team {
            model: Reviewer { says, asked: 0 },
            sandbox: Local(&REGISTRY),
        },
        source: Known(holes.to_vec()),
    }
}

pub(in super::super) fn replay() -> Result<()> {
    moved("other.ts", |_| "export const extra = 1\n".into(), "landed")?;
    moved(
        "bun.lock",
        |lock| lock.replace("left@1.0.0", "left@1.0.1"),
        "stale",
    )?;
    moved("bun.lock", str::to_owned, "stale")?;
    let with = |variant| Case { variant, ..PLAIN };
    let dir = tempdir()?;
    sealed(&project(dir.path(), with("big"))?)?;
    kept_rows()?;
    retired()?;
    survivors()?;
    refusal_kept()?;
    for variant in ["young", "unpublished", "rewrites"] {
        waits(variant)?;
    }
    let broken = Case {
        tested: "4.3.6",
        ..PLAIN
    };
    let failed = ["resolved", "checks_failed"];
    for case in [broken, with("stale"), with("impostor")] {
        turned_down(case, Says::Yes, Outcome::Regression, &failed)?;
    }
    let refused = ["checks_failed"];
    turned_down(with("foreign"), Says::Yes, Outcome::NoRepair, &refused)?;
    let due = ["resolved", "passed", "rejected"];
    turned_down(PLAIN, Says::No, Outcome::Rejected, &due)?;
    set_up(with("own-setup"))?;
    installed_anew()
}

fn set_up(case: Case) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    let own = r#"{"setup":[["bun","install","--production"]]}"#;
    fs::write(repo.root.join(".symbiote.json"), own)?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "setup"])?;
    listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let landed = repo.land_run(run.ticket.id)?;
    assert_eq!(landed.outcome, Outcome::Landed);
    assert!(fixture_text(repo.root.join("bun.lock"))?.contains("zod@4.6.6"));
    Ok(())
}

fn installed_anew() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let inventory = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inventory, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    Local(&REGISTRY).prepare(&plan, &snapshot)?;
    listed(&repo)?;
    assert_eq!(worked(&repo, Says::Yes, &[CURED])?.outcome, Outcome::Ready);
    Ok(())
}
