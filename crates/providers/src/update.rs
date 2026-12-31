use crate::machine;
use crate::sandbox::Sandbox;
use anyhow::{Context, Result};
use symbiote_core::advisory::{AdvisoryRecord, LockedPackage};
use symbiote_core::{Candidate, Claim, Proof, Reply, Severity, Update};
use symbiote_engine::advisory::{AdvisorySource, RELEASE_AGE_SECS, Resolved};
use symbiote_engine::{Base, Plan, Snapshot, Young, now_ms};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub fn resolve(
    sandbox: &mut impl Sandbox,
    snapshot: &Snapshot,
    (base, update): (&Base, &Update),
    source: &mut impl AdvisorySource,
) -> Result<Result<Resolved, String>> {
    let mut ways = vec![update.clone()];
    if update.section.is_empty() {
        let section = "overrides".into();
        ways.push(Update {
            section,
            ..update.clone()
        });
    }
    assert!(ways.len() <= 2);
    assert!(!update.package.is_empty());
    for way in &ways {
        let resolution = match snapshot.resolution(base, way) {
            Ok(resolution) => resolution,
            Err(why) => return Ok(Err(format!("{why:#}"))),
        };
        let answer = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config());
        let answer = answer.inspect_err(|why| eprintln!("An update did not resolve: {why:#}"))?;
        match resolution.accept(&answer) {
            Ok(Some(resolved)) => return judged(resolved, update, source),
            Ok(None) => {}
            Err(why) => return Ok(Err(format!("{why:#}"))),
        }
    }
    let held = format!("{} {}", update.package, update.from);
    Ok(Err(format!("{held} is still needed")))
}

fn judged(
    mut resolved: Resolved,
    update: &Update,
    source: &mut impl AdvisorySource,
) -> Result<Result<Resolved, String>> {
    let (gone, come) = (&resolved.gone, &resolved.come);
    let holes = source.fetch(&[&gone[..], &come[..]].concat())?;
    let is_in = |all: &[LockedPackage], hole: &AdvisoryRecord| {
        let mut all = all.iter();
        all.any(|one| one.name == hole.package && one.version == hole.version)
    };
    let (new, old): (Vec<_>, Vec<_>) = holes.iter().partition(|hole| is_in(come, hole));
    let has = |held: &[&AdvisoryRecord], package: &str, id: &str| {
        let mut held = held.iter();
        held.any(|hole| hole.package == package && hole.id == id)
    };
    let deadline = |date: &str| -> Result<u64> {
        let time = OffsetDateTime::parse(date, &Rfc3339)?;
        Ok((time.unix_timestamp().max(0) as u64 + RELEASE_AGE_SECS) * 1000)
    };
    let until = deadline(&resolved.change.published)?;
    let now = now_ms()?;
    if now < until {
        let candidates = old.iter().copied().filter(|hole| {
            hole.severity == Severity::Critical
                && is_in(gone, hole)
                && !has(&new, &hole.package, &hole.id)
        });
        let mut critical: Vec<_> = candidates.collect();
        let copies = resolved.locked.iter().filter(|one| {
            critical.iter().any(|hole| hole.package == one.name) && !come.contains(one)
        });
        let copies: Vec<_> = copies.cloned().collect();
        if !copies.is_empty() {
            let kept = source.fetch(&copies)?;
            let kept: Vec<_> = kept.iter().collect();
            critical.retain(|hole| !has(&kept, &hole.package, &hole.id));
        }
        if critical.is_empty() {
            return Err(Young(until).into());
        }
        let other = resolved.other_published.as_deref();
        if let Some(other) = other.map(deadline).transpose()?
            && now < other
        {
            return Err(Young(other).into());
        }
    }
    if let Some(hole) = new.iter().find(|hole| !has(&old, &hole.package, &hole.id)) {
        let (id, package) = (&hole.id, &hole.package);
        return Ok(Err(format!("the update brings in {id} in {package}")));
    }
    let package = &update.package;
    let ids = &mut resolved.change.update.ids;
    ids.retain(|id| has(&old, package, id) && !has(&new, package, id));
    if ids.is_empty() {
        let held = format!("{package} {}", update.from);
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
    let Resolved { change, edit, .. } = match resolve(sandbox, snapshot, asked, source)? {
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
        ways: vec![],
        update: Some(Box::new(change)),
        rest: vec![],
    };
    Ok(Reply::Updated(Box::new(Candidate { proof, edit })))
}
