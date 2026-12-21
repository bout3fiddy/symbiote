use crate::{Repo, Ticket, Trace, journal};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use symbiote_core::{Action, Feedback, Outcome, REPLAYS};

const FILE_BYTES_MAX: usize = 48 * 1024;

pub(crate) fn seal(ticket: &Ticket, candidate: &impl Serialize, trace: &Trace) -> Result<String> {
    let publish = trace
        .stages
        .iter()
        .position(|s| s.action == Action::Publish)
        .context("missing publication")?;
    let evidence = json!([
        ticket,
        candidate,
        trace.runtime,
        trace.changed,
        &trace.stages[..=publish]
    ]);
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&evidence)?)
    ))
}

fn validate(trace: &Trace, candidate: &Value) -> Result<()> {
    ensure!(
        trace.outcome == Some(Outcome::Ready) && trace.feedback != Some(Feedback::FalsePositive),
        "proposal is not ready"
    );
    ensure!(
        trace.seal.as_ref() == Some(&seal(&trace.run, candidate, trace)?),
        "missing or changed evidence"
    );
    let probe = candidate["proof"]["claim"]["probe"]
        .as_str()
        .context("missing probe")?;
    let failure = candidate["proof"]["failure"]
        .as_str()
        .context("missing failure")?;
    ensure!(
        !probe.is_empty()
            && !failure.is_empty()
            && trace.fingerprint.as_ref() == Some(&journal::fingerprint(&trace.run.target, probe)),
        "probe mismatch"
    );
    let mut stages = trace.stages.iter().filter(|s| {
        matches!(
            s.action,
            Action::Prove
                | Action::Judge
                | Action::Repair
                | Action::Verify
                | Action::Review
                | Action::Publish
        )
    });
    let mut check = |action, label: &str| {
        stages
            .next()
            .filter(|s| s.action == action && s.result == label && s.duration_ms.is_some())
            .map(|s| &s.meter)
            .context("incomplete or out-of-order review")
    };
    let prove = check(Action::Prove, "reproduced")?;
    let judge = check(Action::Judge, "approved")?;
    let author = check(Action::Repair, "proposed")?
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .context("missing author")?;
    let verify = check(Action::Verify, "passed")?;
    let reviewer = check(Action::Review, "approved")?;
    check(Action::Publish, "completed")?;
    ensure!(
        stages.next().is_none()
            && [judge, reviewer].iter().all(|m| m
                .model
                .as_deref()
                .is_some_and(|id| !id.is_empty() && id != author)),
        "independent review missing"
    );
    let expected = format!("assertion:{:x}", Sha256::digest(failure));
    ensure!(
        prove.replays.len() == REPLAYS
            && prove.replays.iter().all(|r| r == &expected)
            && verify.replays.len() == REPLAYS
            && verify.replays.iter().all(|r| r == "pass"),
        "reproduction mismatch"
    );
    ensure!(
        verify.checks.iter().any(|c| c.phase == "check")
            && verify.checks.iter().all(|c| c.code == 0)
            && verify.guards.values().all(|r| r == "pass"),
        "project checks incomplete"
    );
    Ok(())
}

pub struct Bundle {
    pub ticket: Ticket,
    pub date: String,
    pub tree: String,
    pub base_tree: String,
    pub files: Vec<crate::project::Patch>,
    pub allowed: bool,
}

impl Repo {
    pub(super) fn bundle(&self, id: u64) -> Result<Bundle> {
        let trace = self.trace(id)?.context("unknown run")?;
        let info = self.inspect(id, true)?;
        validate(&trace, &info["evidence"]["candidate"])?;
        let ticket = trace.run;
        let proposal = ticket.proposal.as_ref().context("missing proposal")?;
        let base = &ticket.base.head;
        let commit = &proposal.commit;
        ensure!(
            super::sha(commit)
                && super::sha(base)
                && proposal.branch == format!("symbiote/{id}-{}", &commit[..12]),
            "invalid proposal identity"
        );
        ensure!(
            self.git(&[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", proposal.branch)
            ])? == *commit
                && self.git(&["show", "-s", "--format=%P", commit])? == *base,
            "changed proposal or parent"
        );
        let runtime = trace.runtime.context("missing runtime")?;
        let inventory = self.discover(Some(runtime))?;
        ensure!(
            !inventory.is_harness && inventory.base == ticket.base,
            "invalid target or stale base"
        );
        let scope = inventory.path_scope(runtime);
        let mut paths = trace.changed;
        ensure!(
            (1..=inventory.guidance.max_files).contains(&paths.len())
                && paths.first() == Some(&ticket.target)
                && paths
                    .iter()
                    .all(|p| scope.get(p.as_str()) == Some(&"eligible")),
            "repair outside policy"
        );
        paths.sort();
        let actual = self.git(&["diff", "--no-renames", "--name-only", "-z", base, commit])?;
        ensure!(
            actual == format!("{}\0", paths.join("\0")),
            "changed file set"
        );
        let mut files = vec![];
        for path in paths {
            let entry = self.git(&["--literal-pathspecs", "ls-tree", "-z", commit, "--", &path])?;
            let mode = entry
                .split_whitespace()
                .next()
                .context("missing mode")?
                .to_owned();
            let original =
                self.git(&["--literal-pathspecs", "ls-tree", "-z", base, "--", &path])?;
            ensure!(
                matches!(mode.as_str(), "100644" | "100755")
                    && original.starts_with(&format!("{mode} ")),
                "mode changed"
            );
            let contents = String::from_utf8(self.bytes(
                &["cat-file", "blob", &format!("{commit}:{path}")],
                vec![],
                FILE_BYTES_MAX,
            )?)?;
            files.push(crate::project::Patch {
                path,
                mode,
                contents,
            });
        }
        Ok(Bundle {
            date: self.git(&["show", "-s", "--format=%aI", commit])?,
            tree: self.git(&["rev-parse", &format!("{commit}^{{tree}}")])?,
            base_tree: self.git(&["rev-parse", &format!("{base}^{{tree}}")])?,
            ticket,
            files,
            allowed: !inventory.guidance.proposals_only
                && trace
                    .stages
                    .last()
                    .is_some_and(|s| s.action == Action::Publish),
        })
    }
}
