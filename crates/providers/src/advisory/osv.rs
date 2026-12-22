use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;
use symbiote_core::advisory::{
    ADVISORIES_MAX, AdvisoryInput, AdvisoryRecord, LOCKED_PACKAGES_MAX, LockedPackage, classify,
};
use symbiote_engine::advisory::AdvisorySource;

const OSV_URL: &str = "https://api.osv.dev/v1";
const OSV_TIMEOUT_SECS: u64 = 30;
const OSV_BYTES_MAX: u64 = 2 * 1024 * 1024;
const BATCH_CHUNK_SIZE: usize = 256;
const _: () = {
    assert!(BATCH_CHUNK_SIZE > 0);
    assert!(BATCH_CHUNK_SIZE <= LOCKED_PACKAGES_MAX);
    assert!(OSV_TIMEOUT_SECS > 0);
    assert!(OSV_BYTES_MAX <= usize::MAX as u64);
};

pub(crate) struct Osv;

impl AdvisorySource for Osv {
    fn name(&self) -> &'static str {
        "osv"
    }

    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
        ensure!(packages.len() <= LOCKED_PACKAGES_MAX, "too many packages");
        batch_records(packages)
    }
}

fn osv_vuln(agent: &ureq::Agent, id: &str) -> Result<AdvisoryInput> {
    let mut resp = agent
        .get(format!("{OSV_URL}/vulns/{id}"))
        .call()
        .context("OSV vuln fetch failed")?;
    ensure!(
        resp.status().is_success(),
        "OSV HTTP {}",
        resp.status().as_u16()
    );
    let val: Value = resp
        .body_mut()
        .with_config()
        .limit(OSV_BYTES_MAX)
        .read_json()
        .context("invalid OSV vuln JSON")?;
    let aliases = val["aliases"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let informational = val["affected"].as_array().and_then(|arr| {
        arr.iter().find_map(|a| {
            a["database_specific"]["informational"]
                .as_str()
                .map(str::to_owned)
        })
    });
    let fixed = val["affected"].as_array().and_then(|arr| {
        arr.iter().find_map(|a| {
            a["ranges"].as_array().and_then(|ranges| {
                ranges.iter().find_map(|r| {
                    r["events"].as_array().and_then(|ev| {
                        ev.iter()
                            .find_map(|e| e["fixed"].as_str().map(str::to_owned))
                    })
                })
            })
        })
    });
    Ok(AdvisoryInput {
        id: val["id"].as_str().unwrap_or(id).to_owned(),
        aliases,
        summary: val["summary"].as_str().unwrap_or_default().to_owned(),
        details: val["details"].as_str().unwrap_or_default().to_owned(),
        withdrawn: val.get("withdrawn").is_some_and(|v| !v.is_null()),
        informational,
        severity: val["database_specific"]["severity"]
            .as_str()
            .map(str::to_owned),
        fixed,
    })
}

fn batch_records(packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
    let mut records = Vec::new();
    if !packages.is_empty() {
        let cfg = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(OSV_TIMEOUT_SECS)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(cfg);
        let mut fetched_ids = BTreeSet::new();
        for chunk in packages.chunks(BATCH_CHUNK_SIZE) {
            let body = query_batch(&agent, chunk)?;
            let results = body["results"].as_array().context("missing OSV results")?;
            ensure!(results.len() == chunk.len(), "incomplete OSV batch");
            for (pkg, res) in chunk.iter().zip(results.iter()) {
                let Some(vulns) = res["vulns"].as_array() else {
                    continue;
                };
                for vuln in vulns {
                    if records.len() >= ADVISORIES_MAX {
                        break;
                    }
                    let id = vuln["id"].as_str().context("missing OSV record id")?;
                    if !fetched_ids.insert((pkg.name.clone(), id.to_owned())) {
                        continue;
                    }
                    let entry = osv_vuln(&agent, id)?;
                    if let Some(rec) = classify(pkg, &entry) {
                        records.push(rec);
                    }
                }
            }
        }
    }

    assert!(records.len() <= ADVISORIES_MAX);
    Ok(records)
}
fn query_batch(agent: &ureq::Agent, chunk: &[LockedPackage]) -> Result<Value> {
    assert!(!chunk.is_empty());
    assert!(chunk.len() <= BATCH_CHUNK_SIZE);
    let queries: Vec<Value> = chunk
        .iter()
        .map(|p| {
            json!({
                "package": {"name": p.name, "ecosystem": p.ecosystem},
                "version": p.version,
            })
        })
        .collect();
    let mut resp = agent
        .post(format!("{OSV_URL}/querybatch"))
        .send_json(json!({"queries": queries}))
        .context("OSV batch query failed")?;
    ensure!(
        resp.status().is_success(),
        "OSV HTTP {}",
        resp.status().as_u16()
    );
    let body: Value = resp
        .body_mut()
        .with_config()
        .limit(OSV_BYTES_MAX)
        .read_json()
        .context("invalid OSV batch JSON")?;

    Ok(body)
}
