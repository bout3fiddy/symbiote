use crate::fixture::{fixture_bytes, keep};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use symbiote_core::{
    Outcome,
    accept::{Gate, Merge, Next, Open, Phase, Place, due, rest_ms, turns},
    pace::HOUR_MS,
};
use symbiote_engine::{
    Repo,
    acceptance::{Bundle, Policy, Remote},
};

pub fn sweep() -> Result<()> {
    for gate in [Gate::Missing, Gate::Running, Gate::Failed, Gate::Passed] {
        let phase = Phase::Checking("patch".into());
        for phase in [&phase, &Phase::Preparing] {
            let next = phase.decide("base", "later", phase.sha(), gate, false);
            assert_eq!(next, Next::Rebase, "held back while main is {gate:?}");
        }
        assert!(phase.decide("base", "base", Some("other"), gate, false) == Next::Stale);
        assert!(phase.decide("base", "base", None, gate, false) == Next::Stale);
        assert!(
            (phase.decide("base", "base", Some("patch"), gate, false) == Next::Merge)
                == (gate == Gate::Passed)
        );
        assert!(Phase::Preparing.decide("base", "base", None, gate, false) == Next::Publish);
        let merging = Phase::Merging("patch".into());
        let publishing = Phase::Publishing("patch".into());
        for (current, unmade) in [("base", Next::Retry), ("later", Next::Rebase)] {
            assert!(merging.decide("base", current, None, gate, false) == Next::Retry);
            assert!(publishing.decide("base", current, None, gate, false) == unmade);
            let arrived = publishing.decide("base", current, Some("patch"), gate, false);
            assert!(arrived == Next::Check);
        }
        assert!(phase.decide("base", "patch", None, gate, false) == Next::Monitor);
        assert!(merging.decide("base", "later", None, gate, true) == Next::Monitor);
    }
    in_turn();
    beside();
    rests();
    Ok(())
}

fn in_turn() {
    use Place::{InFlight, InLine, Merged};
    let open = [InLine, Merged(8), Merged(7), InLine, InLine];
    let place = |(nr, place)| Open {
        id: nr as u64 + 1,
        place,
        priority: Default::default(),
        retry: false,
        isolated_since_ms: None,
        is_taken: false,
        is_apart: false,
        sent_ms: Some(0),
        after_ms: 0,
    };
    let open: Vec<_> = open.into_iter().enumerate().map(place).collect();
    let ids = |open: &[Open]| turns(open, 0).map(|fix| fix.id).collect::<Vec<_>>();
    assert_eq!(
        ids(&open),
        [2, 1, 4, 5],
        "the last one merged, then the line"
    );
    let change = |id: usize, place, is_taken, after_ms| {
        let mut open = open.clone();
        open[id - 1] = Open {
            place,
            is_taken,
            after_ms,
            ..open[id - 1]
        };
        open
    };
    for (place, is_taken) in [(InFlight, false), (InLine, true), (InFlight, true)] {
        let one = change(4, place, is_taken, 9);
        assert_eq!(ids(&one), [2, 4], "one check at a time");
        assert_eq!(due(&one[3..], 8), None, "a second check beside the first");
        for other in [(InFlight, false), (InLine, true), (InFlight, true)] {
            let mut both = one.clone();
            (both[4].place, both[4].is_taken, both[4].after_ms) = (other.0, other.1, 10);
            assert_eq!(ids(&both), [2, 4, 5], "three fixes in flight");
            assert_eq!(due(&both[3..], 8), None, "a fix overtook those in flight");
            assert_eq!(due(&both[3..], 9), (!is_taken).then_some(4));
        }
        let far = Open {
            place: InFlight,
            after_ms: 60_000,
            ..open[4]
        };
        let rests = [one[0], far];
        assert_eq!(ids(&rests), [1, 5], "a fix at rest is in flight");
        assert_eq!(due(&rests, 8), Some(1));
        let woken = [one[0], Open { after_ms: 8, ..far }];
        assert_eq!(due(&woken, 8), Some(5), "a new fix before one in flight");
    }
    let resting = change(1, InLine, false, 9);
    assert_eq!(due(&resting[..1], 8), None);
    assert_eq!(due(&resting[..1], 9), Some(1));
    for (is_taken, now_ms) in [(false, 8), (true, 9)] {
        let watched = change(2, Merged(8), is_taken, 9);
        assert_eq!(due(&watched, now_ms), Some(1), "an earlier merge came up");
        let both = [resting[0], watched[1], watched[2], watched[3]];
        assert_eq!(due(&both, 8), Some(4), "a resting fix held up the line");
    }
}

fn beside() {
    let fix = |id, place, is_apart| Open {
        id,
        place,
        priority: Default::default(),
        retry: false,
        isolated_since_ms: None,
        is_taken: is_apart,
        is_apart,
        sent_ms: Some(0),
        after_ms: 0,
    };
    for apart in 0..=4 {
        for flying in 0..=3 {
            let pushed = (1..).zip([[true; 4], [false; 4]].concat());
            let pushed = pushed.filter(|(id, _)| *id <= apart || (5..5 + flying).contains(id));
            let mut open: Vec<_> = pushed
                .map(|(id, is_apart)| fix(id, Place::InFlight, is_apart))
                .collect();
            open.push(fix(9, Place::InLine, false));
            let ids = Vec::from_iter(turns(&open, 0).map(|fix| fix.id));
            assert!(ids.iter().all(|id| *id > 4), "two hands on one fix");
            let has_room = flying == 0;
            assert_eq!(ids.contains(&9), has_room, "{apart} beside {flying}");
            let later = turns(&open, HOUR_MS).any(|fix| fix.id == 9);
            assert!(
                later,
                "{apart} apart and {flying} in flight held on too long"
            );
            for fix in open.iter_mut().filter(|fix| fix.id < 9) {
                (fix.is_taken, fix.is_apart, fix.after_ms) = (false, false, 60_000);
            }
            let is_offered = turns(&open, 0).any(|fix| fix.id == 9);
            assert!(is_offered, "a resting check held up the line");
        }
    }
}

fn rests() {
    for gate in [Gate::Running, Gate::Failed, Gate::Passed] {
        let rests = [Next::Rebase, Next::Retry, Next::Wait].map(|next| rest_ms(Some((next, gate))));
        assert_eq!(rests[0], 0);
        assert!((1_000..10_000).contains(&rests[1]));
        let is_long = rests[2] == rest_ms(None) && rests[2] > rests[1];
        assert_eq!(is_long, gate != Gate::Running, "held up the line");
    }
}

#[derive(Clone)]
struct Host {
    base: String,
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
    fn stage(&mut self, _: &Policy, bundle: &Bundle, parent: &str) -> Result<String> {
        ensure!(parent == self.main && bundle.files.len() == 1 && bundle.tree != bundle.base_tree);
        let mut stage_head = self.candidate.clone();
        if let Some(proposal) = &bundle.ticket.proposal {
            stage_head = proposal.commit.clone();
        }
        if self.publishes > 0 {
            stage_head = format!("{:040x}", self.publishes);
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
        let known = [&*self.base, &self.main, &self.candidate];
        ensure!(known.contains(&head));
        Ok(if head == self.base {
            Gate::Passed
        } else {
            self.gate
        })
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
    fn delete_branch(&mut self, _: &Policy, _: &str) -> Result<()> {
        self.branch = None;
        Ok(())
    }
}

fn host(main: String, candidate: String) -> Host {
    Host {
        base: main.clone(),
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
        serde_json::to_vec(&json!({
            "repository": "sample/project",
            "repository_id": 1,
            "branch": "main",
            "app_id": 123,
            "checks": ["tests"]
        }))?,
    )?;
    Ok(())
}

pub fn preflight(repo: &Repo) -> Result<()> {
    configure(repo)?;
    repo.start_work()?;
    assert!(!repo.automatic()?, "merged without permission");
    let path = repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fixture_bytes(&path)?)?;
    policy["automatic"] = json!(true);
    policy["default_checks"] = json!(["default"]);
    fs::write(&path, serde_json::to_vec(&policy)?)?;
    repo.start_work()?;
    assert!(repo.automatic()?);
    let policy = repo.github_policy()?;
    assert!(policy.required("main") == ["default"]);
    assert!(policy.required("proposal") == ["tests"]);
    Ok(())
}

pub(super) fn check_with(repo: &Repo, [script, digest]: [&str; 2]) -> Result<()> {
    let path = repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fixture_bytes(&path)?)?;
    assert!(policy.is_object());
    assert_eq!(digest.len(), 64);
    policy["verifier_sha256"] = json!(digest);
    fs::write(&path, serde_json::to_vec(&policy)?)?;
    fs::write(repo.state_dir.join("verify"), script)?;
    repo.start_work()
}

pub(super) fn reject_unclean(repo: &Repo, id: u64) -> Result<()> {
    let mut opened = false;
    let mut remote = host(repo.base()?.head, String::new());
    let refused = repo.accept(id, || {
        opened = true;
        Ok(&mut remote)
    });
    assert!(refused.is_err());
    assert!(!opened);
    assert!(repo.deliveries()?.is_empty());
    Ok(())
}

pub fn replay(repo: &Repo, id: u64) -> Result<Value> {
    let dry = repo.review(id)?;
    assert!(dry["independent_review"] == true);
    assert!(dry["published"] == false);
    let base = repo.base()?;
    let head = dry["proposal"]["commit"]
        .as_str()
        .context("missing commit")?
        .to_owned();
    let mut host = host(base.head.clone(), head.clone());
    let dir = &repo.state_dir;
    check_evidence(repo, id)?;
    let config = dir.join("github.json");
    assert!(
        repo.accept(id, || Ok(&mut host)).is_err(),
        "missing policy accepted"
    );
    configure(repo)?;
    let policy = dir.join("policy.json");
    fs::write(&policy, br#"{"proposals_only":true}"#)?;
    assert!(repo.accept(id, || Ok(&mut host)).is_err());
    assert!(host.publishes == 0, "proposal-only write");
    fs::remove_file(policy)?;
    let fresh = || {
        let dir = tempfile::tempdir()?;
        let copy = crate::fixture::duplicate(&repo.root, dir.path())?;
        assert_eq!(copy.approvals()?, repo.approvals()?);
        Ok((dir, copy))
    };
    let (_dir, verifier) = fresh()?;
    check_verifier(&verifier, id, host.clone())?;
    reject_failed_delivery(id, &host, &fresh)?;
    let (_dir, delivered) = fresh()?;
    replay_lost_replies(&delivered, id, &mut host, &head)?;
    assert_eq!(delivered.base()?, base);
    assert_eq!(delivered.recent()?[0].outcome, Outcome::Landed);
    fs::remove_file(config)?;
    Ok(json!({
        "publishes": host.publishes,
        "merges": host.merges,
        "lost_replies": 2,
        "failed_gate_blocked": true,
        "advanced_main_reconciled": true,
        "post_merge_failure_reported": true
    }))
}

fn replay_lost_replies(repo: &Repo, id: u64, host: &mut Host, head: &str) -> Result<()> {
    assert!(repo.accept(id, || Ok(&mut *host)).is_err());
    let reopened = Repo::open(&repo.root)?;
    reopened.accept(id, || Ok(&mut *host))?;
    host.gate = Gate::Running;
    reopened.accept(id, || Ok(&mut *host))?;
    assert!(host.merges == 0);
    assert!(repo.land_run(id).is_err());
    host.gate = Gate::Passed;
    assert!(reopened.accept(id, || Ok(&mut *host)).is_err());
    assert!(host.merges == 1);
    host.main = "a".repeat(40);
    repo.accept(id, || Ok(&mut *host))?;
    let receipt = repo.accept(id, || Ok(&mut *host))?;
    assert!(receipt["outcome"] == "landed");
    assert!(receipt["delivery"]["merged"] == head);
    assert!(repo.approvals()?.is_empty());
    assert!(repo.accept(id, || -> Result<&mut Host> { bail!("unexpected write") })? == receipt);
    assert!(host.publishes == 1);
    assert!(host.merges == 1);
    Ok(())
}

fn check_evidence(repo: &Repo, id: u64) -> Result<()> {
    let raw = repo.inspect(id, true)?;
    let mut bare = raw.clone();
    bare["evidence"] = json!({});
    keep(repo, &bare)?;
    assert!(repo.review(id).is_err(), "missing proof accepted");
    assert!(repo.land_run(id).is_err(), "manual landing without proof");
    for (stage, field, value) in [
        ("review", "model", json!("nobody")),
        ("prove", "replays", json!([])),
        ("verify", "checks", json!([])),
    ] {
        let mut bad = raw.clone();
        let stages = bad["stages"].as_array_mut().context("missing stages")?;
        let meter = &mut stages
            .iter_mut()
            .find(|s| s["action"] == stage)
            .context("missing stage")?["meter"];
        meter[field] = value;
        keep(repo, &bad)?;
        assert!(repo.review(id).is_err(), "bad {stage} accepted");
        assert!(
            repo.land_run(id).is_err(),
            "manual landing with bad {stage}"
        );
    }

    check_panel(repo, id, &raw)?;
    keep(repo, &raw)
}

fn check_panel(repo: &Repo, id: u64, raw: &Value) -> Result<()> {
    {
        let mut single = raw.clone();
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
        keep(repo, &single)?;
        assert!(repo.review(id).is_err(), "single review vote accepted");
    }
    {
        let mut same_family = raw.clone();
        let review = same_family["stages"]
            .as_array_mut()
            .context("missing stages")?
            .iter_mut()
            .find(|s| s["action"] == "review")
            .context("missing review")?;
        let first_voter = review["meter"]["calls"][0]["model"].clone();
        review["meter"]["calls"][1]["model"] = first_voter;
        keep(repo, &same_family)?;
        assert!(repo.review(id).is_err(), "same-family review vote accepted");
    }
    Ok(())
}

fn check_verifier(repo: &Repo, id: u64, mut host: Host) -> Result<()> {
    host.disconnect = false;
    let dir = &repo.state_dir;
    let config = dir.join("github.json");
    let mut wrong: Value = serde_json::from_slice(&fixture_bytes(&config)?)?;
    wrong["verifier_sha256"] = json!("0".repeat(64));
    fs::write(&config, serde_json::to_vec(&wrong)?)?;
    let verifier = dir.join("verify");
    fs::write(&verifier, "echo verified")?;
    repo.accept(id, || Ok(&mut host))?;
    assert!(repo.accept(id, || Ok(&mut host)).is_err());
    assert!(host.merges == 0, "changed verifier allowed");
    fs::remove_file(verifier)?;

    Ok(())
}

fn reject_failed_delivery(
    id: u64,
    host: &Host,
    fresh: &impl Fn() -> Result<(tempfile::TempDir, Repo)>,
) -> Result<()> {
    let (_dir, repo) = fresh()?;
    let mut failed = host.clone();
    failed.disconnect = false;
    assert!(
        repo.accept(id, || -> Result<&mut Host> { bail!("no sign-in") })
            .is_err()
    );
    assert_eq!(repo.deliveries()?.len(), 1);
    let fix = repo.approvals()?[0].id;
    repo.refuse(fix, ("It is too wide.", false), || Ok(&mut failed))?;
    let (_dir, repo) = fresh()?;
    let mut red = failed.clone();
    assert_eq!(repo.approvals()?.len(), 1);
    repo.accept(id, || Ok(&mut red))?;
    assert_eq!((repo.approvals()?.len(), repo.deliveries()?.len()), (1, 1));
    let free = repo.next(u64::MAX >> 1)?;
    assert!(free.is_none(), "two would merge one fix");
    red.changed = true;
    assert!(repo.accept(id, || Ok(&mut red)).is_err());
    assert!(red.merges == 0);
    red.changed = false;
    red.refused = true;
    assert!(repo.accept(id, || Ok(&mut red)).is_err());
    assert!(red.merges == 0);
    red.refused = false;
    repo.accept(id, || Ok(&mut red))?;
    red.gate = Gate::Failed;
    assert!(repo.accept(id, || Ok(&mut red))?["delivery"]["gate"] == "failed");
    assert!(repo.inbox(8)?["items"][0]["reason"] == "post_merge_failed");
    let (_dir, repo) = fresh()?;
    repo.accept(id, || Ok(&mut failed))?;
    for gate in [Gate::Failed, Gate::Passed, Gate::Failed, Gate::Passed] {
        failed.gate = gate;
        let result = repo.accept(id, || Ok(&mut failed))?;
        assert!(result["outcome"].is_null());
    }
    failed.gate = Gate::Failed;
    let result = repo.accept(id, || Ok(&mut failed))?;
    assert!(result["outcome"].is_null());
    assert_eq!(result["pending"]["phase"], "preparing");
    let split = "SELECT body -> '$.split' FROM line WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.read::<bool>(split, [id])?, [true]);
    assert!(failed.merges == 0);
    Ok(())
}
