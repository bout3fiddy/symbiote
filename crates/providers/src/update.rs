use crate::machine;
use crate::sandbox::Sandbox;
use crate::verification;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use symbiote_core::Update;
use symbiote_engine::advisory::{AdvisoryLedger, AdvisorySource, Resolved, choose};
use symbiote_engine::{Repo, Sheet};

pub fn resolve(
    sandbox: &mut impl Sandbox,
    repo: &Repo,
    (head, update): (&str, &Update),
    source: &mut impl AdvisorySource,
) -> Result<Resolved> {
    let resolution = repo.resolution(head, update)?;
    let answer = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config())?;
    let resolved = resolution.accept(repo, &answer)?;
    let holes = source.fetch(&[resolved.package()])?;
    if let Some(hole) = holes.first() {
        bail!("the update brings in {} in {}", hole.id, hole.package);
    }
    assert_eq!(&resolved.change.update, update);
    assert!(!resolved.edit.edits.is_empty());
    assert_eq!(resolved.package().version, update.to);
    Ok(resolved)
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
    let resolved = resolve(sandbox, repo, (&base.head, &update), source)?;
    let runtime = resolved.runtime;
    let inventory = repo.discover_base(base.clone(), Some(runtime))?;
    let mut plan = repo.plan(inventory, runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    snapshot.install(&mut plan, (&update, &resolved.edit))?;
    assert!(plan.installed.is_some());
    sandbox.prepare(&plan, &snapshot)?;
    let fault = verification::installed(sandbox, &plan, &snapshot, &mut Sheet::default())?;
    if let Some(why) = fault {
        bail!("the installed update does not pass the checks: {why}");
    }
    ensure!(repo.base()? == base, "base changed during the preview");
    Ok(json!({"update": update, "verified": true}))
}
