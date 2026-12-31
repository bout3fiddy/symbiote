use super::*;
use crate::{Plan, Sheet, Snapshot, Workers};
use std::ops::ControlFlow::{Break, Continue};
use std::process::Command;
use symbiote_core::{Reply, Step};

impl Snapshot {
    pub(crate) fn execute(
        &self,
        workers: &mut impl Workers,
        (step, plan, sheet): (&Step, &Plan, &mut Sheet),
        (policy, mut moved): (Option<&Policy>, Option<&mut Approval>),
    ) -> Result<Reply> {
        let mut reply = workers.execute(step, plan, self, sheet)?;
        if moved.is_some() {
            match &mut reply {
                Reply::Parted { .. } => return Ok(Reply::Review(false)),
                Reply::Verify { checks, .. } => {
                    let timed_out = sheet.meter.checks.iter().any(|check| check.code == 124);
                    ensure!(!timed_out, "rebase verification timed out");
                    *checks &= sheet.meter.clean_suite();
                }
                _ => {}
            }
            if let Some(why) = own_fault(sheet, &reply) {
                sheet.meter.verified = Some(Box::new(Verified::Refused));
                sheet.meter.summary = Some(why);
                return Ok(Reply::Review(false));
            }
        } else if let Some(command) = &sheet.shared {
            bail!("broken base: `{command}` fails there too");
        }
        let (Step::Verify(fix), Reply::Verify { .. } | Reply::Installed(_)) = (step, &reply) else {
            return Ok(reply);
        };
        if reply.repair_failed() || sheet.shared.is_some() || !sheet.refused.is_empty() {
            return Ok(reply);
        }
        if let Some(job) = moved.as_deref_mut() {
            assert!(policy.is_some());
            assert!(job.proven_on.is_some());
            job.changed_proofs = sheet.changed_proofs.take().unwrap_or_default();
        }
        let Some(policy) = policy else {
            return Ok(reply);
        };
        let Some(verifier) = &policy.verifier_sha256 else {
            return Ok(reply);
        };
        let tree = match &moved {
            Some(job) => job.tree.clone(),
            None => {
                let changes = self.patched(plan, &fix.edit).context("invalid edit")?;
                self.repo.stage_tree(&plan.base.head, &changes)?
            }
        };
        assert!(sha(&tree));
        assert_eq!(verifier.len(), 64);
        let cached = moved.as_ref().and_then(|job| job.verified_tree.as_deref());
        sheet.meter.verified = Some(Box::new(Verified::Broken));
        if let Some(why) = self.repo.verify_project(policy, &tree, cached)? {
            sheet.meter.verified = Some(Box::new(Verified::Refused));
            sheet.correction = Some(json!({"check_diagnostic":why}));
            sheet.meter.summary = Some(why);
            return Ok(Reply::Review(false));
        }
        if let Some(job) = moved {
            job.verified_tree = Some(tree.clone());
        }
        sheet.meter.verified = Some(Box::new(Verified::Passed {
            tree,
            verifier: verifier.clone(),
        }));
        Ok(reply)
    }
}

fn own_fault(sheet: &Sheet, reply: &Reply) -> Option<String> {
    let failed = matches!(
        reply,
        Reply::Verify { checks: false, .. } | Reply::Installed(false)
    );
    if !failed || !sheet.is_own || sheet.is_gone || !sheet.refused.is_empty() {
        return None;
    }
    assert!(sheet.shared.is_none());
    assert!(!sheet.meter.differential_pass);
    let told = sheet.correction.as_ref();
    let told = told.and_then(|told| told["check_diagnostic"].as_str());
    let told = told.or(sheet.meter.summary.as_deref());
    let told = told.filter(|why| !why.trim().is_empty());
    let why = told.unwrap_or("A project check fails only with this change.");
    Some(symbiote_core::clipped(why, crate::state::REASON_BYTES_MAX).to_owned())
}

impl Repo {
    pub(crate) fn check_local(&self, row: &Row, commit: &str) -> Result<crate::Lease> {
        let id = row.run.context("missing run")?;
        assert!(!row.is_delivered());
        assert!(sha(commit));
        let check = || {
            let policy = self.project_policy()?;
            let Some(policy) = policy.filter(|p| p.verifier_sha256.is_some()) else {
                return self.hold_head().map(Continue);
            };
            let run = self.trace(id)?.context("missing trace")?;
            let tree = self.git(&["rev-parse", &format!("{commit}^{{tree}}")])?;
            if run.passed_tree(Some(&policy)) != Some(&tree)
                && let Some(why) = self.verify_project(&policy, &tree, None)?
            {
                return Ok(Break(why));
            }
            let head = self.hold_head()?;
            self.confirm_pass(&policy, &tree)?;
            Ok(Continue(head))
        };
        let (end, error) = match check() {
            Ok(Continue(head)) => return Ok(head),
            Ok(Break(why)) => (Outcome::Rejected, anyhow::anyhow!(why)),
            Err(error) => {
                let mut retry = row.clone();
                let Body::Approval(Approved::Made(job)) = &mut retry.body else {
                    unreachable!()
                };
                job.left = job.left.cut_off(crate::BudgetStop::cut_off(&error)?);
                let left = job.left;
                if !left.is_given_up() {
                    self.change(|db| {
                        if row.state == Progress::Waiting {
                            ensure!(line::row(db, row.id)? == *row, "the delivery went on");
                            return shared::rewrite(db, row.id, retry.approval()?);
                        }
                        line::write(db, &retry, Some(left.after_ms))
                    })?;
                    return Err(error);
                }
                (Outcome::Interrupted, error)
            }
        };
        let why = (end == Outcome::Rejected).then(|| error.to_string());
        let receipt = self.local_receipt(end, None, why.clone());
        self.end(&[(row.clone(), receipt)], |db, id| {
            why.map_or(Ok(()), |text| journal::explain(db, id, &text))
        })?;
        Err(error)
    }

    pub(super) fn confirm_pass(&self, policy: &Policy, tree: &str) -> Result<()> {
        assert!(sha(tree));
        ensure!(self.binding()? == *policy, "policy changed");
        let refusal = self.verify_project(policy, tree, Some(tree))?;
        assert!(refusal.is_none());
        Ok(())
    }

    pub(super) fn verify_project(
        &self,
        policy: &Policy,
        tree: &str,
        passed: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(expected) = &policy.verifier_sha256 else {
            return Ok(None);
        };
        let path = self.state_dir.join("verify");
        ensure!(
            path.is_file() && !path.is_symlink() && sha(tree),
            "missing local verifier or invalid tree"
        );
        let script = bounded(&path, POLICY_BYTES_MAX)?;
        ensure!(
            &format!("{:x}", Sha256::digest(&script)) == expected,
            "local verifier changed"
        );
        if passed == Some(tree) {
            return Ok(None);
        }
        let archive = self.bytes(
            &["archive", "--format=tar", tree],
            vec![],
            ARCHIVE_BYTES_MAX,
        )?;
        assert!(archive.len() <= ARCHIVE_BYTES_MAX);
        assert!(script.len() <= POLICY_BYTES_MAX);
        let limit = crate::state::REASON_BYTES_MAX;
        let mut reply = crate::process::ended(
            Command::new("/bin/bash")
                .env_clear()
                .env("HOME", std::env::var_os("HOME").context("missing home")?)
                .env("PATH", "/usr/bin:/bin")
                .current_dir(&self.state_dir)
                .args(["-c", &String::from_utf8(script)?, "verify", tree]),
            archive,
            [limit, limit],
            VERIFY_SECS_MAX,
        )
        .context("project verification failed")?;
        ensure!(reply.code == 0, "project verification failed");
        reply.head.extend(reply.tail);
        let reply = String::from_utf8_lossy(&reply.head);
        if reply == "verified\n" {
            return Ok(None);
        }
        let reason = reply.strip_prefix("rejected\n").map(str::trim);
        let reason = reason.context("incomplete project verification")?;
        ensure!(!reason.is_empty(), "project verification gave no reason");
        if reason.len() <= limit {
            return Ok(Some(reason.to_owned()));
        }
        let first = symbiote_core::clipped(reason, limit / 2);
        let mut tail = reason.len() - limit + first.len() + 5;
        while !reason.is_char_boundary(tail) {
            tail += 1;
        }
        assert!(tail > first.len());
        assert!(tail < reason.len());
        Ok(Some(format!("{first}\n...\n{}", &reason[tail..])))
    }
}
