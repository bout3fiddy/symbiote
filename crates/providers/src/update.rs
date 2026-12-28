use crate::machine;
use crate::sandbox::Sandbox;
use crate::verification;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use symbiote_engine::Repo;
use symbiote_engine::advisory::{AdvisoryLedger, AdvisorySource, choose};

pub fn preview(
    sandbox: &mut impl Sandbox,
    repo: &Repo,
    (ledger, id, registry): (&AdvisoryLedger, &str, &str),
    source: &mut impl AdvisorySource,
) -> Result<Value> {
    let base = repo.base()?;
    ensure!(ledger.head == base.head, "the report is for another commit");
    let update = choose(ledger, id)?;
    let resolution = repo.resolution(&base.head, &update, registry)?;
    let resolved = machine::resolve(sandbox.machine(), resolution.path(), &resolution.config())?;
    let (candidate, resolved) = resolution.candidate(&resolved)?;
    assert_eq!(candidate.name, update.package);
    assert_eq!(candidate.version, update.to);
    let holes = source.fetch(std::slice::from_ref(&candidate))?;
    if let Some(hole) = holes.first() {
        anyhow::bail!("the update brings in {} in {}", hole.id, hole.package);
    }
    let inventory = repo.discover_base(base.clone(), Some(resolution.runtime()))?;
    let mut plan = repo.plan(inventory, resolution.runtime())?;
    let snapshot = repo.snapshot(&plan)?;
    resolution.apply(&mut plan, &snapshot, resolved)?;
    assert!(plan.installed.is_some());
    sandbox.prepare(&plan, &snapshot)?;
    verification::installed(sandbox, &plan, &snapshot)
        .context("the installed update does not pass the checks")?;
    ensure!(repo.base()? == base, "base changed during the preview");
    Ok(json!({"update": update, "verified": true}))
}
