mod delivery;
mod evidence;
mod rebase;
mod reopen;
mod shared;
mod turn;
pub use evidence::Bundle;
pub(crate) use evidence::{bugs, seal, update_scope, validate};
pub use rebase::Recheck;
use shared::{MEMBERS_MAX, Member, carried};
pub(crate) use turn::approval;
use turn::{Claimed, Main, Step};

use crate::database::{Saving, rows};
use crate::line::{self, Body, Draft, Progress, Row, SYMBIOTE};
use crate::{Record, Repo, Ticket, Trace, journal, learning::bounded};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;
use symbiote_core::{
    Outcome,
    accept::{Gate, Merge, Phase, TRIES_MAX},
    line::OPEN_MAX,
    schedule::{CutOff, Unfinished},
};

const POLICY_BYTES_MAX: usize = 16384;
const CHECKS_MAX: usize = 64;
const NAME_BYTES_MAX: usize = 128;
const ARCHIVE_BYTES_MAX: usize = 128 * 1024 * 1024;
const VERIFY_SECS_MAX: u64 = 1800;
const FIX: &str = "SELECT json_quote(id) FROM line WHERE kind = 'fix' AND run = ?1
    AND coalesce(outcome, 'ready') = 'ready'";
const _: () = {
    assert!(POLICY_BYTES_MAX < ARCHIVE_BYTES_MAX);
    assert!(CHECKS_MAX * NAME_BYTES_MAX <= POLICY_BYTES_MAX);
    assert!(crate::SOURCE_BYTES_MAX <= ARCHIVE_BYTES_MAX);
};

pub(crate) fn sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub repository: String,
    pub repository_id: u64,
    pub branch: String,
    pub app_id: u64,
    pub checks: Vec<String>,
    #[serde(default)]
    pub default_checks: Option<Vec<String>>,
    #[serde(default)]
    verifier_sha256: Option<String>,
    #[serde(default)]
    pub automatic: bool,
}

impl Policy {
    pub fn required(&self, branch: &str) -> &[String] {
        if branch == self.branch {
            self.default_checks.as_deref().unwrap_or(&self.checks)
        } else {
            &self.checks
        }
    }

    pub fn validate(&self) -> Result<()> {
        let name = |s: &str| {
            (1..=NAME_BYTES_MAX).contains(&s.len())
                && !s.starts_with('.')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        ensure!(
            self.repository
                .split_once('/')
                .is_some_and(|(o, r)| name(o) && name(r))
                && name(&self.branch)
                && self.repository_id > 0
                && self.app_id > 0,
            "invalid repository binding"
        );
        for checks in [&self.checks[..], self.required(&self.branch)] {
            ensure!(
                (!checks.is_empty() || self.verifier_sha256.is_some())
                    && checks.len() <= CHECKS_MAX
                    && checks.iter().all(|s| !s.trim().is_empty()
                        && s.len() <= NAME_BYTES_MAX
                        && !s.chars().any(char::is_control)),
                "required checks missing or invalid"
            );
        }
        ensure!(
            self.verifier_sha256
                .as_ref()
                .is_none_or(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "invalid verifier fingerprint"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    policy: Option<Policy>,
    base: String,
    branch: String,
    commit: String,
    tree: String,
    proven_on: Option<String>,
    rechecked_after: u64,
    failure: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changed_proofs: Vec<(usize, String)>,
    #[serde(default)]
    left: Unfinished,
    verified_tree: Option<String>,
    refused: Option<String>,
    tries: u32,
    failed: Vec<String>,
    #[serde(default)]
    failed_on: Option<String>,
    merged_nr: Option<u32>,
    #[serde(default)]
    sent_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocked_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    group: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<Member>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<(usize, String)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    split: bool,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Approved {
    Given {},
    Made(Box<Approval>),
}

pub use symbiote_core::accept::{Checks, Refusal};

#[derive(Debug)]
pub struct Paused;

impl std::fmt::Display for Paused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitHub asked for a pause")
    }
}

impl std::error::Error for Paused {}

#[derive(Debug)]
struct Unfit(u64);

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        assert!(self.0 > 0);
        write!(f, "the evidence of run {} no longer holds", self.0)
    }
}

impl std::error::Error for Unfit {}

impl Approval {
    fn matches_run(&self, run: &Ticket) -> bool {
        assert!(run.id > 0);
        assert!(sha(&self.commit));
        let made = run.proposal.as_ref();
        self.base == run.base.head
            && made.is_some_and(|p| p.commit == self.commit && p.branch == self.branch)
    }

    pub(crate) fn is_merged(&self) -> bool {
        let is_merged = matches!(self.phase, Phase::Monitoring(_));
        assert_eq!(is_merged, self.merged_nr.is_some());
        is_merged
    }

    fn landed(&mut self, nr: u32) -> Result<String> {
        assert!(!self.is_merged());
        let head = self
            .phase
            .sha()
            .context("missing merged revision")?
            .to_owned();
        self.blocked_ms = None;
        self.phase = Phase::Monitoring(head.clone());
        self.merged_nr = Some(nr);
        assert_ne!(self.merged_nr, Some(0));
        Ok(head)
    }

    fn receipt(&self, outcome: Outcome, gate: Gate, own: Option<Gate>) -> Result<Receipt> {
        assert!(outcome != Outcome::Landed || self.is_merged());
        assert_eq!(outcome == Outcome::Landed, own.is_some());
        let merged = self.phase.sha().filter(|_| own.is_some());
        let policy = self.policy.as_ref().context("missing policy")?;
        Ok(Receipt {
            repository: policy.repository.clone(),
            merged: merged.map(str::to_owned),
            shared: !self.riders().is_empty(),
            is_sent_back: false,
            gate,
            own,
            before: None,
            outcome,
            note: None,
        })
    }

    fn unpublish(&mut self) {
        assert!(!matches!(
            self.phase,
            Phase::Merging(_) | Phase::Monitoring(_)
        ));
        if let Phase::Checking(head) | Phase::Publishing(head) = &self.phase {
            self.refused = Some(head.clone());
        }
        assert_ne!(self.refused.as_ref(), Some(&self.base));
        self.blocked_ms = None;
        self.group.clear();
        self.on = None;
        self.phase = Phase::Preparing;
    }

    fn clear_branch(&self, remote: &mut impl Remote) -> Result<bool> {
        let policy = self.policy.as_ref().context("missing policy")?;
        let refused = self.refused.as_deref().filter(|head| *head != self.base);
        let own = self.phase.sha().or(refused);
        assert!(self.branch.starts_with("symbiote/"));
        assert_ne!(own, Some(&*self.base));
        if let Some(head) = own.filter(|_| !self.is_merged()) {
            remote.cancel(policy, &self.branch, head)?;
        }
        let open = remote.branch(policy, &self.branch)?;
        let is_own = open.is_some() && open.as_deref() == own;
        if is_own {
            remote.delete_branch(policy, &self.branch)?;
            let left = remote.branch(policy, &self.branch)?;
            ensure!(left.is_none(), "GitHub kept the branch of a fix");
        }
        Ok(is_own || open.is_none())
    }

    fn prepare(repo: &Repo, run: &Ticket, policy: Option<Policy>) -> Result<Self> {
        let made = run.proposal.as_ref().context("missing proposal")?;
        let is_ours = policy.as_ref().is_none_or(|p| p.branch == run.base.branch);
        ensure!(is_ours && sha(&made.commit), "unexpected proposal identity");
        let approval = Self {
            policy,
            base: run.base.head.clone(),
            branch: made.branch.clone(),
            commit: made.commit.clone(),
            tree: repo.git(&[
                "rev-parse",
                "--verify",
                &format!("{}^{{tree}}", made.commit),
            ])?,
            proven_on: None,
            rechecked_after: 0,
            failure: None,
            changed_proofs: vec![],
            left: Unfinished {
                id: run.id,
                ..Unfinished::default()
            },
            verified_tree: None,
            refused: None,
            tries: 0,
            failed: vec![],
            failed_on: None,
            merged_nr: None,
            sent_ms: 0,
            blocked_ms: None,
            group: vec![],
            batch: None,
            on: None,
            parts: vec![],
            split: false,
            phase: Phase::Preparing,
        };
        approval.validate(run.id)?;
        assert!(approval.matches_run(run));
        assert!(approval.phase.sha().is_none());
        Ok(approval)
    }

    fn holds_group(&self) -> bool {
        assert!(sha(&self.commit));
        let is_whole = |member: &Member| member.row > 0 && sha(&member.sha) && sha(&member.tree);
        let is_tip = |lead: &Member| self.phase.sha() == Some(&lead.sha);
        assert!(self.group.len() <= OPEN_MAX as usize);
        self.on.as_ref().is_none_or(|on| {
            is_whole(on)
                && !self.group.is_empty()
                && on.sha != self.base
                && self.phase.sha() != Some(&on.sha)
        }) && (self.group.len() != 1 || self.on.is_some())
            && self.group.len() <= MEMBERS_MAX
            && self.group.iter().all(is_whole)
            && self.group.last().is_none_or(is_tip)
    }

    fn recovered(&mut self, failed: Vec<String>) -> Vec<String> {
        assert!(!self.is_merged());
        let is_here = self.failed_on.as_ref() == Some(self.parent());
        self.failed_on = (!failed.is_empty()).then(|| self.parent().clone());
        let mut passed = std::mem::replace(&mut self.failed, failed);
        passed.retain(|test| is_here && !self.failed.contains(test));
        assert!(passed.iter().all(|test| !test.is_empty()));
        passed
    }

    fn validate(&self, run: u64) -> Result<()> {
        assert!(run > 0);
        self.policy.as_ref().map_or(Ok(()), Policy::validate)?;
        let head = self.phase.sha();
        ensure!(
            sha(&self.base)
                && sha(&self.commit)
                && sha(&self.tree)
                && self.proven_on.as_deref().is_none_or(sha)
                && self.verified_tree.as_deref().is_none_or(sha)
                && self.refused.as_deref().is_none_or(sha)
                && self.failed_on.as_deref().is_none_or(sha)
                && self.left.id == run
                && self.tries < TRIES_MAX
                && (self.tries > 0 || self.failed.is_empty())
                && self.merged_nr.is_some() == matches!(self.phase, Phase::Monitoring(_))
                && head.is_none_or(|head| sha(head) && head != self.base)
                && self.branch == format!("symbiote/{run}-{}", &self.commit[..12])
                && (self.blocked_ms.is_none() || matches!(self.phase, Phase::Checking(_)))
                && self.batch != Some(0)
                && self.holds_group(),
            "invalid delivery"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub repository: String,
    pub merged: Option<String>,
    pub gate: Gate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Gate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Gate>,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_sent_back: bool,
}

impl Receipt {
    fn kept(self, is_kept: bool) -> Self {
        assert_eq!(self.outcome, Outcome::Landed);
        assert_ne!(self.gate, Gate::Running);
        assert!(self.merged.is_some());
        if is_kept {
            return self;
        }
        Self {
            merged: None,
            own: None,
            before: None,
            outcome: Outcome::Stale,
            ..self
        }
    }

    pub(crate) fn broke_main(&self) -> bool {
        let is_own = self.is_red_after() && !self.is_suspect();
        assert!(!is_own || self.gate == Gate::Failed);
        assert!(!is_own || !self.shared);
        is_own
    }

    pub(crate) fn is_suspect(&self) -> bool {
        let is_unsure = self.shared || self.own == Some(Gate::Missing);
        let is_open = self.own.is_some() && self.gate == Gate::Missing;
        let is_suspect = is_unsure && (is_open || self.is_red_after());
        assert!(!is_suspect || self.gate != Gate::Passed);
        assert!(!is_suspect || self.merged.is_some());
        is_suspect
    }

    pub(crate) fn is_red_after(&self) -> bool {
        assert_eq!(self.merged.is_some(), self.outcome == Outcome::Landed);
        assert!(self.own.is_none() || self.merged.is_some());
        assert!(self.before.is_none() || self.own.is_some());
        let is_red = self.gate == Gate::Failed && self.own != Some(Gate::Passed);
        self.merged.is_some() && is_red && self.before != Some(Gate::Failed)
    }
}

pub trait SignIn: Send + 'static {
    type Remote: Remote + Clone + Send + 'static;
    fn open(&mut self) -> Result<Self::Remote>;
    fn revision(&self) -> Result<u64>;
}

#[derive(Clone, Copy, Hash)]
pub struct Parked<'a> {
    pub id: u64,
    pub head: &'a str,
    pub base: &'a str,
    since: u64,
    expired: bool,
}

pub trait Remote {
    fn unchanged(&mut self, _: &Policy, _: Option<Parked<'_>>) -> Result<bool> {
        Ok(false)
    }
    fn remember(&mut self, _: &Policy, _: Parked<'_>) -> Result<()> {
        Ok(())
    }
    fn current(&mut self, policy: &Policy) -> Result<String>;
    fn stage(&mut self, policy: &Policy, bundle: &Bundle, parent: &str) -> Result<String>;
    fn publish(&mut self, policy: &Policy, branch: &str, head: &str) -> Result<()>;
    fn branch(&mut self, policy: &Policy, branch: &str) -> Result<Option<String>>;
    fn checks(&mut self, policy: &Policy, branch: &str, head: &str) -> Result<Gate>;
    fn verify(&mut self, policy: &Policy, head: &str, tree: &str, base: &str) -> Result<()>;
    fn contains(&mut self, policy: &Policy, head: &str, tip: &str) -> Result<bool>;
    fn merge(&mut self, policy: &Policy, head: &str) -> Result<Merge>;
    fn rerun(&mut self, _policy: &Policy, _head: &str) -> Result<bool> {
        Ok(false)
    }
    fn results(
        &mut self,
        _: &Policy,
        _branch: &str,
        _head: &str,
        _: Option<&Checks>,
    ) -> Result<Checks> {
        Ok(Checks::default())
    }
    fn cancel(&mut self, _: &Policy, _branch: &str, _head: &str) -> Result<()> {
        Ok(())
    }
    fn delete_branch(&mut self, _policy: &Policy, _branch: &str) -> Result<()> {
        Ok(())
    }
}

fn add(db: &Saving<'_>, run: &Ticket, body: Body) -> Result<u64> {
    let made = run.proposal.as_ref().context("missing proposal")?;
    assert!(run.id > 0);
    assert!(matches!(body, Body::Approval(_)));
    let fix = rows::<u64>(db, FIX, [run.id])?.pop();
    line::add(
        db,
        &Draft {
            parent: fix.or(run.bug),
            words: made.title.clone(),
            body,
            added_by: SYMBIOTE.into(),
            run: Some(run.id),
        },
    )
}

impl Repo {
    pub(crate) fn approve(
        &self,
        db: &Saving<'_>,
        run: &Ticket,
        policy: Option<Policy>,
    ) -> Result<u64> {
        let approval = Approval::prepare(self, run, policy)?;
        assert!(!approval.is_merged());
        let row = add(db, run, Body::Approval(Approved::Made(Box::new(approval))))?;
        assert!(row > 0);
        Ok(row)
    }

    pub fn automatic(&self) -> Result<bool> {
        Ok(self.delivery_policy()?.is_some())
    }

    pub(crate) fn delivery_policy(&self) -> Result<Option<Policy>> {
        let file = self.state_dir.join("github.json");
        if !file.try_exists()? && !file.is_symlink() {
            return Ok(None);
        }
        Ok(Some(self.binding()?).filter(|policy| policy.automatic))
    }

    fn verify_project(&self, policy: &Policy, tree: &str) -> Result<Option<String>> {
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
        let archive = self.bytes(
            &["archive", "--format=tar", tree],
            vec![],
            ARCHIVE_BYTES_MAX,
        )?;
        assert!(archive.len() <= ARCHIVE_BYTES_MAX);
        assert!(script.len() <= POLICY_BYTES_MAX);
        let reply = crate::process::run(
            Command::new("/bin/bash")
                .env_clear()
                .env("HOME", std::env::var_os("HOME").context("missing home")?)
                .env("PATH", "/usr/bin:/bin")
                .current_dir(&self.state_dir)
                .args(["-c", &String::from_utf8(script)?, "verify", tree]),
            archive,
            POLICY_BYTES_MAX,
            VERIFY_SECS_MAX,
        )
        .context("project verification failed")?;
        let reply = String::from_utf8_lossy(&reply);
        if reply == "verified\n" {
            return Ok(None);
        }
        let reason = reply.strip_prefix("rejected\n").map(str::trim);
        let reason = reason.context("incomplete project verification")?;
        ensure!(!reason.is_empty(), "project verification gave no reason");
        Ok(Some(reason.to_owned()))
    }

    pub fn validate_project(&self) -> Result<Value> {
        self.idle()?;
        let policy = self.binding()?;
        let base = self.base()?;
        ensure!(
            self.clean()? && base.branch == policy.branch && policy.verifier_sha256.is_some(),
            "expected configured verifier and clean default branch"
        );
        let tree = self.git(&["rev-parse", "--verify", &format!("{}^{{tree}}", base.head)])?;
        assert!(sha(&tree));
        if let Some(reason) = self.verify_project(&policy, &tree)? {
            bail!("project verification failed: {reason}");
        }
        ensure!(base == self.base()?, "base moved");
        Ok(json!({"base":base,"tree":tree,"verified":true,"published":false}))
    }

    fn binding(&self) -> Result<Policy> {
        let file = self.state_dir.join("github.json");
        assert!(file.is_absolute());
        ensure!(
            file.is_file() && !file.is_symlink(),
            "missing local GitHub policy in .git/symbiote/github.json"
        );
        let p: Policy = serde_json::from_slice(&bounded(&file, POLICY_BYTES_MAX)?)?;
        p.validate()?;
        Ok(p)
    }

    pub fn start_work(&self) -> Result<()> {
        let others = self.leaving()?;
        let mut working = self.working()?.into_iter();
        ensure!(
            working.all(|job| others.contains(&job.id)),
            "outstanding work"
        );
        let policy = self.delivery_policy()?;
        ensure!(policy.is_none() || self.clean()?, "clean checkout required");
        let is_open = |fix: &Row| fix.merged_nr().is_none();
        if !self.deliveries()?.iter().any(is_open) {
            self.refresh()?;
        }
        let base = self.base()?;
        let fits = policy.as_ref().is_none_or(|p| p.branch == base.branch);
        ensure!(fits, "wrong branch");
        assert!(!base.branch.is_empty());
        Ok(())
    }

    pub fn github_policy(&self) -> Result<Policy> {
        self.binding()
    }

    pub fn idle(&self) -> Result<()> {
        ensure!(self.working()?.is_empty(), "work pending");
        if let Some(row) = self.deliveries()?.first() {
            let id = row.run.context("missing run")?;
            assert!(row.is_delivered() && row.outcome.is_none());
            assert!(id > 0);
            bail!("GitHub review {id} pending, resume it with review --apply")
        }
        Ok(())
    }

    pub fn review(&self, id: u64) -> Result<Value> {
        let trace = self.trace(id)?.context("unknown run")?;
        if trace.outcome != Some(Outcome::Ready) {
            return Ok(json!({"id":id,"outcome":trace.outcome,"delivery":trace.delivery}));
        }
        let pending = approval(&self.store().open()?, id)?;
        if let Some(row) = pending.filter(Row::is_delivered) {
            return Ok(json!({"id":id,"pending":row.approval()?}));
        }
        let bundle = self.bundle(id, None)?;
        assert_eq!(bundle.ticket.id, id);
        assert!(bundle.ticket.proposal.is_some());
        Ok(json!({
            "id":id,"base":bundle.ticket.base,"proposal":bundle.ticket.proposal,
            "independent_review":true,"files":trace.changed,
            "proposals_only":!bundle.allowed,"github_configured":self.binding().is_ok(),
            "published":false
        }))
    }
}

pub(crate) fn close(db: &Saving<'_>, row: &Row, receipt: &Receipt) -> Result<Record> {
    assert_eq!(receipt.merged.is_some(), receipt.outcome == Outcome::Landed);
    let id = row.run.context("missing run")?;
    let job = row.approval()?;
    let mut trace = journal::trace(db, id)?.context("missing trace")?;
    if receipt.outcome != Outcome::Landed
        && let Some(mut whole) = rows(db, crate::round::list::CHUNK, [id])?.pop()
    {
        if crate::round::list::refused_since(&trace, job.rechecked_after) {
            crate::round::list::refresh(&mut whole, &job.changed_proofs)?;
        }
        let stale = (receipt.outcome == Outcome::Stale).then_some(crate::round::list::STALE);
        let parts = if let Some(why) = receipt.note.as_deref().or(stale) {
            (0..=whole.proof.rest.len())
                .map(|nr| (nr, why.to_owned()))
                .collect()
        } else {
            let mut parts = job.parts.clone();
            parts.push((0, String::new()));
            parts
        };
        crate::round::list::split(db, &mut trace, &whole, &parts, Some(job.rechecked_after))?;
    }
    trace.delivery = Some(receipt.clone());
    journal::save(db, &trace)?;
    let record = crate::state::finish(db, trace.run, receipt.outcome)?;
    assert_eq!(record.ticket.id, id);
    Ok(record)
}
