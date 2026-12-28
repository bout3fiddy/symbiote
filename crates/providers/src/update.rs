use crate::machine;
use crate::sandbox::Sandbox;
use crate::verification;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use symbiote_core::advisory::LockedPackage;
use symbiote_core::{Candidate, Claim, Proof, Reply, Update};
use symbiote_engine::advisory::{AdvisoryLedger, AdvisorySource, Resolved, choose};
use symbiote_engine::{Base, Plan, Repo, Sheet, Snapshot};

pub fn resolve(
    sandbox: &mut impl Sandbox,
    snapshot: &Snapshot,
    (base, update): (&Base, &Update),
    source: &mut impl AdvisorySource,
) -> Result<Resolved> {
    let resolution = snapshot.resolution(base, update)?;
    let answer = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config())?;
    let resolved = resolution.accept(&answer)?;
    let new = resolved.package();
    let old = LockedPackage {
        version: update.from.clone(),
        ..new.clone()
    };
    let holes = source.fetch(&[old, new])?;
    if let Some(hole) = holes.iter().find(|hole| hole.version == update.to) {
        bail!("the update brings in {} in {}", hole.id, hole.package);
    }
    let is_named = holes.iter().any(|hole| update.ids.contains(&hole.id));
    let held = format!("{} {}", update.package, update.from);
    ensure!(is_named, "no advisory names {held} any more");
    assert_eq!(&resolved.change.update, update);
    assert!(!resolved.edit.edits.is_empty());
    assert_eq!(resolved.package().version, update.to);
    Ok(resolved)
}

pub fn prove(
    sandbox: &mut impl Sandbox,
    source: &mut impl AdvisorySource,
    (plan, snapshot): (&Plan, &Snapshot),
    claim: &Claim,
) -> Result<Reply> {
    let update = plan.update.as_ref().context("no update")?;
    let asked = (&plan.base, update);
    let Resolved { change, edit, .. } = resolve(sandbox, snapshot, asked, source)?;
    let ids = update.ids.join(", ");
    let failure = format!("{} {} is affected by {ids}", update.package, update.from);
    assert!(!update.ids.is_empty());
    assert!(!edit.edits.is_empty());
    let proof = Proof {
        claim: claim.clone(),
        failure,
        judge_reasons: vec![],
        update: Some(Box::new(change)),
    };
    Ok(Reply::Updated(Box::new(Candidate { proof, edit })))
}

pub fn preview(
    sandbox: &mut impl Sandbox,
    repo: &Repo,
    (ledger, id, registry): (&AdvisoryLedger, &str, &str),
    source: &mut impl AdvisorySource,
) -> Result<Value> {
    let base = repo.base()?;
    ensure!(ledger.head == base.head, "the report is for another commit");
    let update = choose(ledger, id, registry)?;
    let inventory = repo.discover_base(base.clone(), None)?;
    let runtime = inventory.selection();
    let mut plan = repo.plan(inventory, runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let resolved = resolve(sandbox, &snapshot, (&base, &update), source)?;
    snapshot.install(&mut plan, (&resolved.change, &resolved.edit))?;
    assert!(plan.installed.is_some());
    sandbox.prepare(&plan, &snapshot)?;
    let fault = verification::installed(sandbox, &plan, &snapshot, &mut Sheet::default())?;
    if let Some(why) = fault {
        bail!("the installed update does not pass the checks: {why}");
    }
    ensure!(repo.base()? == base, "base changed during the preview");
    Ok(json!({"update": update, "verified": true}))
}
