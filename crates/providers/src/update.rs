use crate::machine;
use crate::sandbox::Sandbox;
use anyhow::{Context, Result};
use symbiote_core::advisory::LockedPackage;
use symbiote_core::{Candidate, Claim, Proof, Reply, Update};
use symbiote_engine::advisory::{AdvisorySource, Resolved};
use symbiote_engine::{Base, Plan, Snapshot, Young, now_ms};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const RELEASE_AGE_SECS: i64 = 72 * 60 * 60;

pub fn resolve(
    sandbox: &mut impl Sandbox,
    snapshot: &Snapshot,
    (base, update): (&Base, &Update),
    source: &mut impl AdvisorySource,
) -> Result<Result<Resolved, String>> {
    let resolution = match snapshot.resolution(base, update) {
        Ok(resolution) => resolution,
        Err(why) => return Ok(Err(format!("{why:#}"))),
    };
    let answer = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config())?;
    let resolved = match resolution.accept(&answer) {
        Ok(resolved) => resolved,
        Err(why) => return Ok(Err(format!("{why:#}"))),
    };
    let published = OffsetDateTime::parse(&resolved.change.published, &Rfc3339)?;
    let old_ms = (published.unix_timestamp() + RELEASE_AGE_SECS).max(0) as u64 * 1000;
    if now_ms()? < old_ms {
        return Err(Young(old_ms).into());
    }
    let new = resolved.package();
    let old = LockedPackage {
        version: update.from.clone(),
        ..new.clone()
    };
    let holes = source.fetch(&[old, new])?;
    if let Some(hole) = holes.iter().find(|hole| hole.version == update.to) {
        let (id, package) = (&hole.id, &hole.package);
        return Ok(Err(format!("the update brings in {id} in {package}")));
    }
    if !holes.iter().any(|hole| update.ids.contains(&hole.id)) {
        let held = format!("{} {}", update.package, update.from);
        return Ok(Err(format!("no advisory names {held} any more")));
    }
    assert_eq!(&resolved.change.update, update);
    assert!(!resolved.edit.edits.is_empty());
    assert_eq!(resolved.package().version, update.to);
    Ok(Ok(resolved))
}

pub fn prove(
    sandbox: &mut impl Sandbox,
    source: &mut impl AdvisorySource,
    (plan, snapshot): (&Plan, &Snapshot),
    claim: &Claim,
) -> Result<Reply> {
    let update = plan.update.as_ref().context("no update")?;
    let asked = (&plan.base, update);
    let Resolved { change, edit } = match resolve(sandbox, snapshot, asked, source)? {
        Ok(resolved) => resolved,
        Err(why) => {
            eprintln!("{} cannot be updated: {why}", update.package);
            return Ok(Reply::Installed(false));
        }
    };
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
