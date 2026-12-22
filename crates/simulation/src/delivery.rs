use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use symbiote_core::{
    Outcome,
    accept::{Gate, Merge, Next, Phase},
};
use symbiote_engine::{
    Repo,
    acceptance::{Bundle, Policy, Remote},
};

pub fn sweep() -> Result<()> {
    for gate in [Gate::Missing, Gate::Running, Gate::Failed, Gate::Passed] {
        let phase = Phase::Checking("patch".into());
        ensure!(phase.decide("base", "later", Some("patch"), gate, false) == Next::Rebase);
        ensure!(Phase::Preparing.decide("base", "later", None, gate, false) == Next::Rebase);
        ensure!(phase.decide("base", "base", Some("other"), gate, false) == Next::Stale);
        ensure!(phase.decide("base", "base", None, gate, false) == Next::Stale);
        ensure!(
            (phase.decide("base", "base", Some("patch"), gate, false) == Next::Merge)
                == (gate == Gate::Passed)
        );
        ensure!(
            (Phase::Preparing.decide("base", "base", None, gate, false) == Next::Publish)
                == (gate == Gate::Passed)
        );
        ensure!(
            Phase::Publishing("patch".into()).decide("base", "base", None, gate, false)
                == Next::Uncertain
        );
        ensure!(
            Phase::Merging("patch".into()).decide("base", "base", None, gate, false)
                == Next::Uncertain
        );
        let merging = Phase::Merging("patch".into());
        ensure!(merging.decide("base", "later", None, gate, false) == Next::Stale);
        ensure!(merging.decide("base", "later", None, gate, true) == Next::Monitor);
    }
    Ok(())
}

#[derive(Clone)]
struct Host {
    main: String,
    branch: Option<String>,
    candidate: String,
    gate: Gate,
    publishes: u32,
    merges: u32,
    disconnect: bool,
    changed: bool,
    refused: bool,
}

impl Remote for &mut Host {
    fn current(&mut self, _: &Policy) -> Result<String> {
        Ok(self.main.clone())
    }
    fn stage(&mut self, _: &Policy, bundle: &Bundle) -> Result<String> {
        ensure!(
            bundle.ticket.base.head == self.main
                && bundle.files.len() == 1
                && bundle.tree != bundle.base_tree
        );
        let mut stage_head = self.candidate.clone();
        if let Some(proposal) = &bundle.ticket.proposal {
            stage_head = proposal.commit.clone();
        }
        self.candidate = stage_head.clone();
        Ok(stage_head)
    }
    fn publish(&mut self, _: &Policy, _: &str, head: &str) -> Result<()> {
        ensure!(self.branch.is_none() && head == self.candidate);
        self.publishes += 1;
        self.branch = Some(head.into());
        if self.disconnect {
            bail!("lost publication response")
        }
        Ok(())
    }
    fn branch(&mut self, _: &Policy, _: &str) -> Result<Option<String>> {
        Ok(self.branch.clone())
    }
    fn checks(&mut self, _: &Policy, _: &str, head: &str) -> Result<Gate> {
        ensure!(head == self.main || head == self.candidate);
        Ok(self.gate)
    }
    fn verify(&mut self, _: &Policy, head: &str, _: &str, base: &str) -> Result<()> {
        ensure!(!self.changed && self.candidate == head && base == self.main);
        Ok(())
    }
    fn contains(&mut self, _: &Policy, head: &str, tip: &str) -> Result<bool> {
        ensure!(head == self.candidate && tip == self.main);
        Ok(self.merges == 1)
    }
    fn merge(&mut self, _: &Policy, head: &str) -> Result<Merge> {
        ensure!(Some(head) == self.branch.as_deref() && self.gate == Gate::Passed);
        if self.refused {
            return Ok(Merge::Refused);
        }
        self.merges += 1;
        self.main = head.into();
        if self.disconnect {
            bail!("lost merge response")
        }
        Ok(Merge::Confirmed)
    }
}

fn host(main: String, candidate: String) -> Host {
    Host {
        main,
        branch: None,
        candidate,
        gate: Gate::Passed,
        publishes: 0,
        merges: 0,
        disconnect: true,
        changed: false,
        refused: false,
    }
}

fn configure(repo: &Repo) -> Result<()> {
    fs::create_dir_all(&repo.state_dir)?;
    fs::write(
        repo.state_dir.join("github.json"),
        serde_json::to_vec(
            &json!({"repository":"sample/project","repository_id":1,"branch":"main","app_id":123,"checks":["tests"]}),
        )?,
    )?;
    Ok(())
}

pub fn preflight(repo: &Repo) -> Result<symbiote_engine::acceptance::Preflight> {
    configure(repo)?;
    let path = repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fs::read(&path)?)?;
    policy["automatic"] = json!(true);
    policy["default_checks"] = json!(["default"]);
    fs::write(&path, serde_json::to_vec(&policy)?)?;
    ensure!(repo.automatic()?);
    let parsed: Policy = serde_json::from_value(policy)?;
    ensure!(parsed.required("main") == ["default"] && parsed.required("proposal") == ["tests"]);
    let mut remote = host(repo.base()?.head, String::new());
    let before = repo.state()?.budget;
    for gate in [Gate::Missing, Gate::Running, Gate::Failed] {
        remote.gate = gate;
        let error = repo
            .github_ready(|| Ok(&mut remote))
            .err()
            .context("missing gate hold")?;
        ensure!(
            error
                .downcast_ref::<symbiote_engine::acceptance::GateHold>()
                .is_some_and(|hold| hold.0 == gate)
        );
        ensure!(repo.state()?.budget == before && remote.publishes == 0);
    }
    remote.gate = Gate::Passed;
    repo.github_ready(|| Ok(&mut remote))
}

pub fn replay(repo: &Repo, id: u64) -> Result<Value> {
    let dry = repo.review(id)?;
    ensure!(dry["independent_review"] == true && dry["published"] == false);
    let base = repo.base()?;
    let head = dry["proposal"]["commit"]
        .as_str()
        .context("missing commit")?
        .to_owned();
    let mut host = host(base.head.clone(), head.clone());
    let dir = &repo.state_dir;
    let trace = dir.join(format!("runs/{id}.json"));
    let proof = dir.join(format!("proof-{id}.json"));
    let raw = fs::read(&trace)?;
    let saved = fs::read(&proof)?;
    let state = repo.state()?;
    fs::write(&proof, b"{}")?;
    ensure!(repo.review(id).is_err(), "missing proof accepted");
    fs::write(&proof, saved)?;
    for (stage, field, value) in [
        ("review", "model", json!("author")),
        ("prove", "replays", json!([])),
        ("verify", "checks", json!([])),
    ] {
        let mut bad: Value = serde_json::from_slice(&raw)?;
        let stages = bad["stages"].as_array_mut().context("missing stages")?;
        let author = stages
            .iter()
            .find(|s| s["action"] == "repair")
            .context("missing author")?["meter"]["model"]
            .clone();
        let meter = &mut stages
            .iter_mut()
            .find(|s| s["action"] == stage)
            .context("missing stage")?["meter"];
        meter[field] = if field == "model" { author } else { value };
        fs::write(&trace, serde_json::to_vec(&bad)?)?;
        ensure!(repo.review(id).is_err(), "bad {stage} accepted");
    }
    {
        let mut single: Value = serde_json::from_slice(&raw)?;
        let review = single["stages"]
            .as_array_mut()
            .context("missing stages")?
            .iter_mut()
            .find(|s| s["action"] == "review")
            .context("missing review")?;
        review["meter"]["calls"]
            .as_array_mut()
            .context("missing review calls")?
            .truncate(1);
        fs::write(&trace, serde_json::to_vec(&single)?)?;
        ensure!(repo.review(id).is_err(), "single review vote accepted");
    }
    {
        let mut same_family: Value = serde_json::from_slice(&raw)?;
        let review = same_family["stages"]
            .as_array_mut()
            .context("missing stages")?
            .iter_mut()
            .find(|s| s["action"] == "review")
            .context("missing review")?;
        let first_voter = review["meter"]["calls"][0]["model"].clone();
        review["meter"]["calls"][1]["model"] = first_voter;
        fs::write(&trace, serde_json::to_vec(&same_family)?)?;
        ensure!(repo.review(id).is_err(), "same-family review vote accepted");
    }
    {
        let mut author_family: Value = serde_json::from_slice(&raw)?;
        let stages = author_family["stages"]
            .as_array_mut()
            .context("missing stages")?;
        let author = stages
            .iter()
            .find(|s| s["action"] == "repair")
            .context("missing author")?["meter"]["model"]
            .as_str()
            .context("missing author model")?
            .to_owned();
        let sibling = if author.contains("kimi") {
            "moonshotai/kimi-k2"
        } else {
            "glm-5.3-flash"
        };
        let review = stages
            .iter_mut()
            .find(|s| s["action"] == "review")
            .context("missing review")?;
        review["meter"]["calls"][1]["model"] = json!(sibling);
        fs::write(&trace, serde_json::to_vec(&author_family)?)?;
        ensure!(
            repo.review(id).is_err(),
            "author-family review vote accepted"
        );
    }
    fs::write(&trace, &raw)?;
    let config = dir.join("github.json");
    ensure!(
        repo.accept(id, || Ok(&mut host)).is_err(),
        "missing policy accepted"
    );
    configure(repo)?;
    let policy = dir.join("policy.json");
    fs::write(&policy, br#"{"proposals_only":true}"#)?;
    ensure!(
        repo.accept(id, || Ok(&mut host)).is_err() && host.publishes == 0,
        "proposal-only write"
    );
    fs::remove_file(policy)?;
    let reset = || -> Result<()> {
        repo.save(&state)?;
        fs::write(&trace, &raw)?;
        Ok(())
    };
    let mut wrong: Value = serde_json::from_slice(&fs::read(&config)?)?;
    wrong["verifier_sha256"] = json!("0".repeat(64));
    fs::write(&config, serde_json::to_vec(&wrong)?)?;
    let verifier = dir.join("verify");
    fs::write(&verifier, "echo verified")?;
    ensure!(
        repo.accept(id, || Ok(&mut host)).is_err() && host.publishes == 0,
        "changed verifier allowed"
    );
    fs::remove_file(verifier)?;
    reset()?;
    configure(repo)?;
    let mut failed = host.clone();
    failed.disconnect = false;
    ensure!(
        repo.accept(id, || -> Result<&mut Host> { bail!("no sign-in") })
            .is_err()
    );
    ensure!(repo.state()?.delivery.is_some());
    repo.withdraw(id)?;
    reset()?;
    let mut red = failed.clone();
    repo.accept(id, || Ok(&mut red))?;
    red.changed = true;
    ensure!(repo.accept(id, || Ok(&mut red)).is_err() && red.merges == 0);
    red.changed = false;
    red.refused = true;
    ensure!(repo.accept(id, || Ok(&mut red)).is_err() && red.merges == 0);
    red.refused = false;
    repo.accept(id, || Ok(&mut red))?;
    red.gate = Gate::Failed;
    ensure!(repo.accept(id, || Ok(&mut red))?["delivery"]["gate"] == "failed");
    ensure!(repo.inbox(8)?["items"][0]["reason"] == "post_merge_failed");
    ensure!(repo.github_ready(|| Ok(&mut red)).is_err());
    reset()?;
    repo.accept(id, || Ok(&mut failed))?;
    failed.gate = Gate::Failed;
    ensure!(repo.accept(id, || Ok(&mut failed))?["outcome"] == "rejected" && failed.merges == 0);
    reset()?;
    ensure!(repo.accept(id, || Ok(&mut host)).is_err());
    let reopened = Repo::open(&repo.root)?;
    reopened.accept(id, || Ok(&mut host))?;
    host.gate = Gate::Running;
    reopened.accept(id, || Ok(&mut host))?;
    ensure!(host.merges == 0 && repo.land_run(id).is_err());
    host.gate = Gate::Passed;
    ensure!(reopened.accept(id, || Ok(&mut host)).is_err() && host.merges == 1);
    host.main = "a".repeat(40);
    repo.accept(id, || Ok(&mut host))?;
    let interrupted = repo.state()?;
    let receipt = repo.accept(id, || Ok(&mut host))?;
    ensure!(receipt["outcome"] == "landed" && receipt["delivery"]["merged"] == head);
    repo.save(&interrupted)?;
    ensure!(repo.accept(id, || -> Result<&mut Host> { bail!("unexpected write") })? == receipt);
    repo.accept(id, || Ok(&mut host))?;
    ensure!(
        host.publishes == 1
            && host.merges == 1
            && repo.base()? == base
            && repo.state()?.recent[0].outcome == Outcome::Landed
    );
    reset()?;
    fs::remove_file(config)?;
    Ok(
        json!({"publishes":host.publishes,"merges":host.merges,"lost_replies":2,"failed_gate_blocked":true,"advanced_main_reconciled":true,"post_merge_failure_reported":true}),
    )
}
