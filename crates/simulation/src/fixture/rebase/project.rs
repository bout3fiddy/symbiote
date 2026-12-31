use super::*;
use sha2::{Digest, Sha256};

const REFUSED: &str = "the boundary is open";
const SLOW: &str = "sleep infinity timed out in 90 ms, main took 37 ms";

pub(super) fn replay() -> Result<()> {
    parts(&[
        || piles::project_refusal(false),
        || piles::project_refusal(true),
        || refused(bun(), false),
        || retry(REFUSED),
        || retry(SLOW),
        broken,
        local,
    ])
}

fn broken() -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), bun(), Change::Disjoint)?;
    exhaust(&repo, id)
}

pub(in crate::fixture) fn exhaust(repo: &Repo, id: u64) -> Result<()> {
    let mut host = MemHost::at(repo.base()?.head);
    repo.accept(id, || Ok(&mut host))?;
    let file = repo.state_dir.join("verify");
    fs::remove_file(&file)?;
    for attempt in 1..=3 {
        assert_eq!(repo.accept(id, || Ok(&mut host)).is_err(), attempt != 3);
        assert_eq!(host.merges, 0);
        if attempt != 3 {
            let item = json!(repo.approvals()?[0].approval()?);
            assert_eq!(item["left"]["cut_offs"], attempt);
            if attempt == 1 {
                fs::write(&file, "echo verified")?;
            } else {
                install(repo, "cat >/dev/null")?;
            }
            waited(repo)?;
        }
    }
    assert!(repo.deliveries()?.is_empty());
    assert_eq!(repo.inspect(id, false)?["outcome"], "interrupted");
    Ok(())
}

pub(in crate::fixture) fn local_policy(repo: &Repo) -> Result<()> {
    let mut policy = repo.github_policy()?;
    policy.automatic = false;
    let file = repo.state_dir.join("github.json");
    fs::write(file, serde_json::to_vec(&policy)?)?;
    assert!(!repo.automatic()?);
    Ok(())
}

fn local() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), bun())?;
    counted_preflight(&repo)?;
    local_policy(&repo)?;
    pair::waiting(&repo, bun())?;
    let mut team = script(bun())?;
    let run = intent::controller(&repo, &mut |_| {}).round(&mut team)?;
    let id = run.context("no fix")?.ticket.id;
    let base = repo.base()?;
    fs::remove_file(repo.state_dir.join("verify"))?;
    assert!(repo.land_run(id).is_err());
    repo.write("UPDATE line SET after_ms = 0 WHERE kind = 'approval'", [])?;
    install(&repo, service::WAITS)?;
    let begun = repo.state_dir.join("begun");
    std::thread::scope(|scope| -> Result<()> {
        let landing = scope.spawn(|| repo.land_run(id));
        idle::until("local verification", || begun.exists())?;
        let changed = install(&repo, "cat >/dev/null; echo rejected; echo changed");
        fs::write(repo.state_dir.join("go"), "")?;
        changed?;
        let landed = landing.join().expect("landing panicked");
        assert!(landed.is_err(), "landed the old pass");
        assert_eq!(repo.base()?, base);
        Ok(())
    })?;
    repo.write("UPDATE line SET after_ms = 0 WHERE kind = 'approval'", [])?;
    assert!(repo.land_run(id).is_err());
    assert_eq!(repo.base()?, base);
    assert_eq!(repo.inspect(id, false)?["delivery"]["note"], "changed");
    Ok(())
}

pub(super) fn install(repo: &Repo, script: &str) -> Result<()> {
    crate::delivery::check_with(repo, [script, &format!("{:x}", Sha256::digest(script))])
}

fn retry(why: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let case = bun();
    let repo = init(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    let slow = "timeout 0.09 sleep infinity || printf '%024000dlast boundary' 0";
    let check = if why == SLOW { slow } else { ":" };
    let script = format!("cat >/dev/null; echo rejected; echo '{why}'; {check}");
    install(&repo, &script)?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: Writer { turn: 0, why },
        sandbox: Disposable::new(case)?,
    };
    let run = intent::controller(&repo, &mut |_| {})
        .round(&mut team)?
        .context("no fix")?;
    assert_eq!(run.outcome, Outcome::Rejected);
    assert_eq!(team.model.turn, 6);
    let trace = repo.inspect(run.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    assert!(stages.iter().all(|s| s["action"] != "review"));
    let checks = stages.iter().filter(|s| s["action"] == "verify");
    assert_eq!(checks.clone().count(), 3);
    for stage in checks {
        assert_eq!(stage["result"], "rejected");
        team.model.reason(&stage["meter"]["summary"])?;
    }
    Ok(())
}

struct Writer {
    turn: usize,
    why: &'static str,
}

impl Writer {
    fn reason(&self, value: &Value) -> Result<()> {
        let why = value.as_str().context("lost reason")?;
        assert!(why.starts_with(self.why));
        assert!(self.why != SLOW || why.ends_with("last boundary"));
        Ok(())
    }
}

impl Model for Writer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let case = bun();
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => json!({"finding":{"title":"upper bound","probe":case.probe}}),
                1 | 2 => json!({"approve":true,"reason":"supported"}),
                3 => case.fix(),
                4 | 5 => {
                    let messages = q["messages"].as_array().context("missing conversation")?;
                    assert!(messages.len() > 4, "paid for review before the check");
                    let last = messages.last().context("lost conversation")?;
                    let text = last["content"].as_str().context("missing message")?;
                    let (_, data) = text.split_once('\n').context("lost correction")?;
                    let told: Value = serde_json::from_str(data)?;
                    self.reason(&told["check_diagnostic"])?;
                    let next = ["Math.min(limit, n)", "Math.min(n, limit, n)"][turn - 4];
                    edits(&[[case.path, "Math.max(n, limit)", next]])
                }
                _ => bail!("paid for another call"),
            };
            Ok(response(pair::answer(&merge_payload(&q)?, answer)))
        })
    }
}
