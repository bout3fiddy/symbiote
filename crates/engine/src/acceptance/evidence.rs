use crate::{Repo, Ticket, Trace, journal};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use symbiote_core::{Action, Feedback, Outcome, REPLAYS};

const FILE_BYTES_MAX: usize = crate::project::SOURCE_BYTES_MAX;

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
    let title = candidate["proof"]["claim"]["title"]
        .as_str()
        .context("missing title")?;
    let existing = candidate["proof"]["claim"]["existing"].as_str();
    let failure = candidate["proof"]["failure"]
        .as_str()
        .context("missing failure")?;
    ensure!(
        !probe.is_empty()
            && !failure.is_empty()
            && trace.fingerprint.as_ref()
                == Some(&journal::claim_fingerprint(
                    &trace.run.target,
                    probe,
                    existing,
                    title
                )),
        "probe mismatch"
    );
    let end = trace
        .stages
        .iter()
        .position(|s| s.action == Action::Publish)
        .context("missing publication")?;
    let stages = &trace.stages[..=end];
    let last = |action| {
        stages
            .iter()
            .rposition(|s| s.action == action)
            .context("missing evidence stage")
    };
    let proof = last(Action::Prove)?;
    let judge = last(Action::Judge)?;
    let edit = last(Action::Repair)?;
    ensure!(
        proof + 1 == judge && judge < edit && edit + 4 == stages.len(),
        "incomplete verification sequence"
    );
    let mut stages = stages[proof..=judge].iter().chain(&stages[edit..]);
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
    let finder = trace
        .stages
        .iter()
        .rev()
        .find(|s| s.action == Action::Hunt)
        .and_then(|s| s.meter.model.as_deref());
    let author_family = symbiote_core::model_family(author);
    let finder_family = finder.map(symbiote_core::model_family);
    ensure!(
        stages.next().is_none()
            && judge.model.as_deref().is_some_and(|id| {
                !id.is_empty() && finder_family != Some(symbiote_core::model_family(id))
            })
            && reviewer.model.as_deref().is_some_and(|id| {
                !id.is_empty()
                    && symbiote_core::model_family(id) != author_family
                    && finder_family != Some(symbiote_core::model_family(id))
            }),
        "independent review missing"
    );
    let distinct_approvals = |stage: &crate::Meter, forbid_author: bool| -> Result<usize> {
        let mut families = std::collections::BTreeSet::new();
        for call in stage
            .calls
            .iter()
            .filter(|call| call.reason.as_deref() == Some("approved"))
        {
            let id = call
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .context("missing voter")?;
            let family = symbiote_core::model_family(id);
            ensure!(
                finder_family != Some(family) && (!forbid_author || family != author_family),
                "panel lacked family independence"
            );
            families.insert(family);
        }
        Ok(families.len())
    };
    ensure!(
        distinct_approvals(judge, false)? >= 2 && distinct_approvals(reviewer, true)? >= 2,
        "panel incomplete"
    );
    let expected = format!("assertion:{:x}", Sha256::digest(failure));
    ensure!(
        prove.replays.len() == REPLAYS
            && prove.replays.iter().all(|r| r == &expected)
            && verify.replays.len() == REPLAYS
            && verify.replays.iter().all(|r| r == "pass"),
        "reproduction mismatch"
    );
    let suite_index = verify
        .checks
        .iter()
        .filter(|c| c.phase == "check")
        .map(|c| c.index)
        .max();
    let checks_ok = if verify.differential_pass {
        verify.checks.iter().all(|c| {
            c.code == 0 || (c.phase == "check" && Some(c.index) == suite_index && c.code != 124)
        })
    } else {
        verify.checks.iter().all(|c| c.code == 0)
    };
    ensure!(
        suite_index.is_some() && checks_ok && verify.guards.values().all(|r| r == "pass"),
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
        let probe = info["evidence"]["candidate"]["proof"]["claim"]["probe"]
            .as_str()
            .context("missing proof")?;
        let pkg = if runtime == crate::Runtime::Rust {
            inventory.package_for(&ticket.target)
        } else {
            None
        };
        let hash = crate::journal::fingerprint(&ticket.target, probe);
        let test = crate::project::regression_path(runtime, &ticket.target, &hash, pkg);
        let existing = info["evidence"]["candidate"]["proof"]["claim"]["existing"].as_str();
        if let Some(file) = existing {
            let valid_test = inventory.is_test_path(runtime, file);
            let started_ok = trace.stages.first().is_some_and(|s| {
                (s.action == Action::Baseline && s.result == "existing_test")
                    || s.action == Action::Prove
            });
            ensure!(
                valid_test
                    && inventory.guidance.readable(file)
                    && paths.len() <= inventory.guidance.max_files
                    && started_ok
                    && self.bytes(
                        &["cat-file", "blob", &format!("{base}:{file}")],
                        vec![],
                        crate::PROBE_BYTES_MAX
                    )? == probe.as_bytes(),
                "existing test evidence mismatch"
            );
        }
        let retain = existing.is_none()
            && inventory.guidance.retain_regression
            && test.is_some()
            && crate::project::probe_isolates_suite(runtime, probe);
        let is_hardening = |p: &str| {
            inventory.guidance.is_hardening(p)
                || (!inventory.guidance.hardening_paths.is_empty()
                    && inventory.is_test_path(runtime, p)
                    && inventory.guidance.readable(p))
        };
        ensure!(
            (1..=inventory.guidance.max_files + usize::from(retain)).contains(&paths.len())
                && (!retain || paths.last() == test.as_ref())
                && paths
                    .iter()
                    .any(|p| scope.get(p.as_str()) == Some(&"eligible"))
                && paths
                    .iter()
                    .all(|p| scope.get(p.as_str()) == Some(&"eligible")
                        || is_hardening(p)
                        || (retain && Some(p) == test.as_ref() && inventory.guidance.permits(p))),
            "repair outside policy"
        );
        paths.sort();
        let actual = self.git(&["diff", "--no-renames", "--name-only", "-z", base, commit])?;
        ensure!(
            actual == format!("{}\0", paths.join("\0")),
            "changed file set"
        );
        let mut files = vec![];
        let expected_regression = crate::project::regression_contents(runtime, &hash, probe);
        for path in paths {
            let entry = self.git(&["--literal-pathspecs", "ls-tree", "-z", commit, "--", &path])?;
            let mode = entry
                .split_whitespace()
                .next()
                .context("missing mode")?
                .to_owned();
            let original =
                self.git(&["--literal-pathspecs", "ls-tree", "-z", base, "--", &path])?;
            let is_reg = retain && test.as_deref() == Some(path.as_str());
            ensure!(
                matches!(mode.as_str(), "100644" | "100755")
                    && if is_reg {
                        original.is_empty() && mode == "100644"
                    } else {
                        original.starts_with(&format!("{mode} "))
                    },
                "mode changed"
            );
            let contents = String::from_utf8(self.bytes(
                &["cat-file", "blob", &format!("{commit}:{path}")],
                vec![],
                FILE_BYTES_MAX,
            )?)?;
            if is_reg {
                ensure!(contents == expected_regression, "changed regression");
            } else if scope.get(path.as_str()) != Some(&"eligible") && is_hardening(&path) {
                let before = String::from_utf8(self.bytes(
                    &["cat-file", "blob", &format!("{base}:{path}")],
                    vec![],
                    FILE_BYTES_MAX,
                )?)?;
                ensure!(
                    symbiote_core::is_strictly_additive(&before, &contents),
                    "hardening edit weakened existing assertions"
                );
            }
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
