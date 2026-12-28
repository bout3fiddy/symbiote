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
    let answer = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config());
    let answer = answer.inspect_err(|why| eprintln!("An update did not resolve: {why:#}"))?;
    let mut resolved = match resolution.accept(&answer) {
        Ok(resolved) => resolved,
        Err(why) => return Ok(Err(format!("{why:#}"))),
    };
    let published = OffsetDateTime::parse(&resolved.change.published, &Rfc3339)?;
    let old_ms = (published.unix_timestamp() + RELEASE_AGE_SECS).max(0) as u64 * 1000;
    if now_ms()? < old_ms {
        return Err(Young(old_ms).into());
    }
    let held = |version: &str| LockedPackage {
        ecosystem: "npm".into(),
        name: update.package.clone(),
        version: version.into(),
    };
    let holes = source.fetch(&[held(&update.from), held(&update.to)])?;
    if let Some(hole) = holes.iter().find(|hole| hole.version == update.to) {
        let (id, package) = (&hole.id, &hole.package);
        return Ok(Err(format!("the update brings in {id} in {package}")));
    }
    let ids = &mut resolved.change.update.ids;
    ids.retain(|id| holes.iter().any(|hole| hole.id == *id));
    if ids.is_empty() {
        let held = format!("{} {}", update.package, update.from);
        return Ok(Err(format!("no advisory names {held} any more")));
    }
    assert!(!resolved.edit.edits.is_empty());
    assert_eq!(resolved.change.update.to, update.to);
    assert!(update.ids.len() >= resolved.change.update.ids.len());
    assert!(!resolved.change.update.ids.is_empty());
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
    let ids = change.update.ids.join(", ");
    let failure = format!("{} {} is affected by {ids}", update.package, update.from);
    assert!(!change.update.ids.is_empty());
    assert!(!edit.edits.is_empty());
    let proof = Proof {
        claim: claim.clone(),
        failure,
        judge_reasons: vec![],
        update: Some(Box::new(change)),
    };
    Ok(Reply::Updated(Box::new(Candidate { proof, edit })))
}
