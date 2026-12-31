use crate::line::AGENT;
use crate::{Overruled, Repo, Runtime, Ticket, Trace, journal, keeps_tests};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use symbiote_core::{Action, Feedback, Outcome, REPLAYS, ballot::MAJORITY};

const FILE_BYTES_MAX: usize = crate::project::SOURCE_BYTES_MAX;
const LOCK_BYTES_MAX: usize = 4 * 1024 * 1024;

pub(crate) fn seal(ticket: &Ticket, candidate: &impl Serialize, trace: &Trace) -> Result<String> {
    assert_eq!(ticket.id, trace.run.id);
    assert!(ticket.proposal.is_some());
    let stages = published(trace)?;
    let mut evidence = json!([ticket, candidate, trace.runtime, trace.changed, stages]);
    let digest = |data: &Value| -> Result<_> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(data)?)))
    };
    if let Some(known) = &trace.seal
        && digest(&evidence)? == *known
    {
        return Ok(known.clone());
    }
    let run = evidence[0].as_object_mut().expect("ticket");
    for key in ["search", "hunt", "finder"] {
        run.remove(key);
    }
    journal::separate(&mut evidence[4], false);
    digest(&evidence)
}

pub(crate) fn validate(
    repo: &Repo,
    trace: &Trace,
    candidate: &Value,
    finders: &[String],
) -> Result<()> {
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
    match candidate["proof"]["update"].is_object() {
        true => verify_update(trace),
        false => {
            let rest = &candidate["proof"]["rest"];
            let rest = Option::<Vec<_>>::deserialize(rest)?.unwrap_or_default();
            verify_stages(trace, failure, finders, &repo.authors(trace, &rest)?)
        }
    }
}

fn verify_update(trace: &Trace) -> Result<()> {
    assert_eq!(trace.outcome, Some(Outcome::Ready));
    assert!(trace.run.proposal.is_some());
    let stages = published(trace)?;
    let proof = stages.iter().rposition(|s| s.action == Action::Prove);
    let stages = &stages[proof.context("missing evidence stage")?..];
    let [prove, verify, review, publish] = stages else {
        bail!("incomplete verification sequence");
    };
    let due = [
        (prove, Action::Prove, "resolved"),
        (verify, Action::Verify, "passed"),
        (review, Action::Review, "approved"),
        (publish, Action::Publish, "completed"),
    ];
    let is_done = |&(stage, action, label): &(&journal::Stage, Action, &str)| {
        stage.action == action && stage.result == label && stage.duration_ms.is_some()
    };
    ensure!(due.iter().all(is_done), "incomplete or out-of-order review");
    ensure!(
        review.meter.approvers().len() >= MAJORITY,
        "panel incomplete"
    );
    ensure!(
        verify.meter.replays.is_empty() && suite_held(&verify.meter),
        "project checks incomplete"
    );
    Ok(())
}

fn bugs(info: &Value) -> usize {
    let parts = info["evidence"]["candidate"]["edit"]["parts"].as_array();
    let bugs = parts.map_or(1, |parts| parts.len().max(1));
    assert!(bugs > 0);
    assert!(bugs <= symbiote_core::pile::LISTED_MAX);
    bugs
}

fn update_scope(
    info: &Value,
    guidance: &crate::Guidance,
    changed: &[String],
) -> Result<Option<bool>> {
    let proof = &info["evidence"]["candidate"]["proof"]["update"];
    if proof.is_null() {
        return Ok(None);
    }
    let update = symbiote_core::Update::deserialize(&proof["update"])?;
    let due = update.paths();
    assert!((1..=2).contains(&due.len()));
    assert!(due.contains(&&update.lockfile));
    let is_all = due.iter().all(|path| changed.contains(path));
    let is_all = is_all && guidance.takes_update(&update);
    Ok(Some(is_all && changed.len() == due.len()))
}

fn verify_stages(
    trace: &Trace,
    failure: &str,
    finders: &[String],
    writers: &[String],
) -> Result<()> {
    let is_kept = |stage: &&journal::Stage| stage.result != "parted";
    let stages = Vec::from_iter(published(trace)?.iter().filter(is_kept));
    let last = |action| {
        stages
            .iter()
            .rposition(|s| s.action == action)
            .context("missing evidence stage")
    };
    let proof = last(Action::Prove)?;
    let judge = last(Action::Judge)?;
    let edit = last(Action::Repair)?;
    let read = last(Action::Review)?;
    let is_cut = read + 3 == stages.len();
    ensure!(
        proof + 1 == judge && judge < edit && edit + 1 < read,
        "incomplete verification sequence"
    );
    let is_step = |s: &&journal::Stage| matches!(s.action, Action::Verify | Action::Review);
    let is_whole = stages[edit + 1..read].iter().all(is_step);
    ensure!(is_whole, "another step between draft and review");
    let kept = stages[proof..=judge].iter().chain([&stages[edit]]);
    let mut stages = kept.chain(&stages[read - 1..]).copied();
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
    let mut verify = check(Action::Verify, "passed")?;
    let reviewer = check(Action::Review, "approved")?;
    if is_cut {
        verify = check(Action::Verify, "passed")?;
    }
    check(Action::Publish, "completed")?;
    ensure!(stages.next().is_none(), "extra evidence");
    validate_review((finders, writers), author, judge, reviewer)?;
    assert!(!failure.is_empty());
    ensure!(
        has_shown(prove, failure)
            && verify.replays.len() == REPLAYS
            && verify.replays.iter().all(|r| r == "pass"),
        "reproduction mismatch"
    );
    ensure!(suite_held(verify), "project checks incomplete");
    Ok(())
}

fn validate_review(
    (finders, writers): (&[String], &[String]),
    author: &str,
    judge: &crate::Meter,
    reviewer: &crate::Meter,
) -> Result<()> {
    assert!(!author.is_empty());
    assert!(writers.iter().any(|model| model == author));
    let is_by_hand = author != AGENT && reviewer.model.as_deref() == Some(AGENT);
    let is_read = is_by_hand || reviewer.approvers().len() >= MAJORITY;
    ensure!(!judge.approvers().is_empty() && is_read, "panel incomplete");
    ensure!(
        !judge.is_approved_by(finders)
            && !reviewer.is_approved_by(writers)
            && reviewer.has_outsider(finders),
        "panel lacked family independence"
    );
    Ok(())
}

pub(super) fn has_shown(prove: &crate::Meter, failure: &str) -> bool {
    assert!(prove.replays.len() <= REPLAYS);
    let expected = format!("assertion:{:x}", Sha256::digest(failure));
    prove.replays.len() == REPLAYS && prove.replays.iter().all(|r| *r == expected)
}

fn published(trace: &Trace) -> Result<&[journal::Stage]> {
    let stages = &trace.stages;
    let end = stages.iter().position(|s| s.action == Action::Publish);
    Ok(&stages[..=end.context("missing publication")?])
}

fn suite_held(verify: &crate::Meter) -> bool {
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
    assert!(!verify.checks.is_empty() || suite_index.is_none());
    suite_index.is_some() && checks_ok && verify.has_held()
}

pub struct Bundle {
    pub(super) edit: symbiote_core::Edit,
    pub(super) runtime: Runtime,
    pub ticket: Ticket,
    pub tree: String,
    pub base_tree: String,
    pub files: Vec<crate::project::Patch>,
    pub allowed: bool,
}

impl Repo {
    pub(super) fn bundle(&self, id: u64, on: Option<&super::Member>) -> Result<Bundle> {
        let trace = self.trace(id)?.context("unknown run")?;
        assert_eq!(trace.run.id, id);
        let inventory = self.proposal_inventory(&trace)?;
        let mut expected = trace.run.base.clone();
        if let Some(on) = on {
            expected.head = self.stack_base(on.clone())?;
            ensure!(
                self.moved(&trace, &on.tree)?.is_empty(),
                "the preceding fix overlaps"
            );
        }
        ensure!(inventory.base == expected, "stale base");
        self.gather(trace, &inventory).context(super::Unfit(id))
    }

    fn stack_base(&self, mut link: super::Member) -> Result<String> {
        for _ in 0..super::OPEN_MAX {
            let parent = self.row(link.row)?;
            let job = parent.approval()?;
            ensure!(link.matches(parent.id, job), "another parent tree");
            if job.is_merged() {
                let tree = self.git(&["rev-parse", &format!("{}^{{tree}}", link.sha)])?;
                ensure!(tree == link.tree, "another parent tree");
                return Ok(link.sha);
            }
            assert!(job.phase.sha().is_some());
            let Some(on) = &job.on else {
                return Ok(job.base.clone());
            };
            assert_ne!(on.row, parent.id);
            link.clone_from(on);
        }
        bail!("circular stack")
    }

    pub(crate) fn gather(&self, trace: Trace, inventory: &crate::Inventory) -> Result<Bundle> {
        let mut info = self.inspect(trace.run.id, true)?;
        validate(
            self,
            &trace,
            &info["evidence"]["candidate"],
            &self.finders(&trace)?,
        )?;
        let runtime = trace.runtime.context("missing runtime")?;
        self.validate_proposal(&trace.run)?;
        let tests = self.overruled_for(&trace.run)?;
        let access = inventory.access(runtime);
        self.validate_scope(&trace, inventory, (runtime, &access, &tests), &info)?;
        let can_be_sent = trace.can_be_sent();
        let ticket = trace.run;
        let base = &ticket.base.head;
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        let mut paths = trace.changed;
        paths.sort_unstable();
        let actual = self.git(&["diff", "--no-renames", "--name-only", "-z", base, commit])?;
        let mut actual: Vec<_> = actual.split_terminator('\0').collect();
        actual.sort_unstable();
        ensure!(actual == paths, "changed file set");
        assert!(paths.windows(2).all(|two| two[0] < two[1]));
        assert!(paths.iter().all(|path| !path.is_empty()));
        let is_update = !info["evidence"]["candidate"]["proof"]["update"].is_null();
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let scope = if is_update { "eligible" } else { access(&path) };
            let is_test = inventory.is_test_path(runtime, &path);
            let most = [FILE_BYTES_MAX, LOCK_BYTES_MAX][usize::from(is_update)];
            files.push(self.bundle_file(path, (base, commit), (scope, is_test, most), &tests)?);
        }
        assert_eq!(files.len(), actual.len());
        assert!(!files.is_empty());
        Ok(Bundle {
            edit: serde_json::from_value(info["evidence"]["candidate"]["edit"].take())?,
            runtime,
            tree: self.git(&["rev-parse", "--verify", &format!("{commit}^{{tree}}")])?,
            base_tree: self.git(&["rev-parse", "--verify", &format!("{base}^{{tree}}")])?,
            ticket,
            files,
            allowed: can_be_sent
                && !inventory.guidance.proposals_only
                && trace
                    .stages
                    .last()
                    .is_some_and(|s| s.action == Action::Publish),
        })
    }

    fn validate_proposal(&self, ticket: &Ticket) -> Result<()> {
        let id = ticket.id;
        let proposal = ticket.proposal.as_ref().context("missing proposal")?;
        let base = &ticket.base.head;
        let commit = &proposal.commit;
        ensure!(
            crate::git::object_id(commit)
                && crate::git::object_id(base)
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
        Ok(())
    }

    fn validate_scope(
        &self,
        trace: &Trace,
        inventory: &crate::Inventory,
        (runtime, access, tests): (Runtime, &impl Fn(&str) -> &'static str, &[Overruled]),
        info: &Value,
    ) -> Result<()> {
        let ticket = &trace.run;
        let base = &ticket.base.head;
        if let Some(is_in) = update_scope(info, &inventory.guidance, &trace.changed)? {
            ensure!(is_in, "repair outside policy");
            return Ok(());
        }
        let paths = &trace.changed;
        let proof = &info["evidence"]["candidate"]["proof"];
        let rest = proof["rest"].as_array().into_iter().flatten();
        let other = rest.map(|one| (&one["proof"]["claim"], Some(&one["run"])));
        for (claim, run) in std::iter::once((&proof["claim"], None)).chain(other) {
            let Some(file) = claim["existing"].as_str() else {
                continue;
            };
            let probe = claim["probe"].as_str().context("missing proof")?;
            let partner;
            let owner = if let Some(run) = run {
                let id = run.as_u64().context("missing test owner")?;
                partner = self.trace(id)?.context("missing test owner")?;
                &partner
            } else {
                trace
            };
            let title = claim["title"].as_str().context("missing test title")?;
            let key = journal::claim_fingerprint(&owner.run.target, probe, Some(file), title);
            let started_ok = owner.stages.first().is_some_and(|s| {
                (s.action == Action::Baseline && s.result == "existing_test")
                    || s.action == Action::Prove
            });
            ensure!(
                inventory.is_test_path(runtime, file)
                    && inventory.guidance.readable(file)
                    && !paths.iter().any(|path| path == file)
                    && paths.len() <= inventory.guidance.max_files
                    && owner.fingerprint.as_ref() == Some(&key)
                    && started_ok
                    && self.bytes(
                        &["cat-file", "blob", &format!("{base}:{file}")],
                        vec![],
                        crate::PROBE_BYTES_MAX
                    )? == probe.as_bytes(),
                "existing test evidence mismatch"
            );
        }
        let guidance = &inventory.guidance;
        let is_eligible = |path: &String| access(path) == "eligible";
        let is_named = |path: &String| tests.iter().any(|test| test.path == *path);
        let is_open = |path: &String| is_eligible(path) || access(path) == "hardening";
        ensure!(
            (1..=guidance.fix_files_max(bugs(info))).contains(&paths.len())
                && (ticket.undo.is_some() || paths.iter().any(is_eligible))
                && paths.iter().all(|path| is_open(path) || is_named(path)),
            "repair outside policy"
        );
        Ok(())
    }

    fn bundle_file(
        &self,
        path: String,
        (base, commit): (&str, &str),
        (scope, is_test, most): (&str, bool, usize),
        tests: &[Overruled],
    ) -> Result<crate::Patch> {
        let entry = self.git(&["--literal-pathspecs", "ls-tree", "-z", commit, "--", &path])?;
        let mode = entry
            .split_whitespace()
            .next()
            .context("missing mode")?
            .to_owned();
        let original = self.git(&["--literal-pathspecs", "ls-tree", "-z", base, "--", &path])?;
        let is_new = original.is_empty();
        ensure!(
            matches!(mode.as_str(), "100644" | "100755")
                && if is_new {
                    is_test && mode == "100644"
                } else {
                    original.starts_with(&format!("{mode} "))
                },
            "mode changed"
        );
        let contents = String::from_utf8(self.bytes(
            &["cat-file", "blob", &format!("{commit}:{path}")],
            vec![],
            most,
        )?)?;
        if scope != "eligible" && !is_new {
            let before = String::from_utf8(self.bytes(
                &["cat-file", "blob", &format!("{base}:{path}")],
                vec![],
                FILE_BYTES_MAX,
            )?)?;
            ensure!(
                keeps_tests(&path, (&before, &contents), tests, scope == "hardening"),
                "hardening edit weakened existing assertions"
            );
        }
        Ok(crate::Patch {
            path,
            mode,
            contents,
        })
    }
}
