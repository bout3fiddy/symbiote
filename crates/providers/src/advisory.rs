use crate::inference::{Model, check_reachability};
use crate::lockfiles::{parse_bun_lock, parse_cargo_lock, parse_go_sum, parse_uv_lock};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::time::Duration;
use symbiote_core::advisory::{
    ADVISORIES_MAX, AdvisoryRecord, LOCKED_PACKAGES_MAX, LockedPackage, OsvVulnInput, classify_osv,
    dedup_advisories,
};
use symbiote_engine::{Meter, Repo, Runtime, atomic, now_ms};

const OSV_URL: &str = "https://api.osv.dev/v1";
const OSV_TIMEOUT_SECS: u64 = 30;
const OSV_BYTES_MAX: u64 = 2 * 1024 * 1024;
const LOCK_FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const BATCH_CHUNK_SIZE: usize = 256;
const FILE: &str = "advisories.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdvisoryLedger {
    pub head: String,
    pub lock_hash: String,
    pub scanned_ms: u64,
    pub packages_scanned: usize,
    pub items: Vec<AdvisoryRecord>,
}

fn parse_package_lock(text: &str) -> Vec<LockedPackage> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(pkgs) = val["packages"].as_object() {
        for (path, meta) in pkgs {
            if out.len() >= LOCKED_PACKAGES_MAX {
                break;
            }
            let Some(name) = path.rsplit_once("node_modules/").map(|(_, n)| n) else {
                continue;
            };
            let Some(ver) = meta["version"].as_str() else {
                continue;
            };
            if !name.is_empty() && !ver.is_empty() && seen.insert((name.to_owned(), ver.to_owned()))
            {
                out.push(LockedPackage {
                    ecosystem: "npm".into(),
                    name: name.to_owned(),
                    version: ver.to_owned(),
                });
            }
        }
    }
    out
}

pub fn collect_locked(repo: &Repo, head: &str) -> Result<(String, Vec<LockedPackage>)> {
    let tree = repo.bytes(
        &["ls-tree", "-r", "--name-only", "-z", head],
        vec![],
        4 * 1024 * 1024,
    )?;
    let mut lock_paths: Vec<String> = tree
        .split(|&b| b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
        .filter(|p| {
            matches!(
                p.rsplit('/').next().unwrap_or(p),
                "bun.lock" | "package-lock.json" | "Cargo.lock" | "go.sum" | "uv.lock"
            )
        })
        .map(str::to_owned)
        .collect();
    lock_paths.sort();
    let mut hasher = Sha256::new();
    let mut packages = Vec::new();
    let mut seen = BTreeSet::new();
    for path in lock_paths {
        let Ok(raw) = repo.bytes(
            &["cat-file", "blob", &format!("{head}:{path}")],
            vec![],
            LOCK_FILE_BYTES_MAX,
        ) else {
            continue;
        };
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(&raw);
        hasher.update(b"\0");
        let Ok(text) = String::from_utf8(raw) else {
            continue;
        };
        let parsed = match path.rsplit('/').next().unwrap_or(&path) {
            "bun.lock" => parse_bun_lock(&text),
            "package-lock.json" => parse_package_lock(&text),
            "Cargo.lock" => parse_cargo_lock(&text),
            "go.sum" => parse_go_sum(&text),
            "uv.lock" => parse_uv_lock(&text),
            _ => vec![],
        };
        for pkg in parsed {
            if packages.len() >= LOCKED_PACKAGES_MAX {
                break;
            }
            if seen.insert(pkg.clone()) {
                packages.push(pkg);
            }
        }
    }
    Ok((format!("{:x}", hasher.finalize()), packages))
}

fn load_ledger(repo: &Repo) -> Result<Option<AdvisoryLedger>> {
    let path = repo.state_dir.join(FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let raw = symbiote_engine::bounded(&path, 512 * 1024)?;
    Ok(Some(serde_json::from_slice(&raw)?))
}

fn save_ledger(repo: &Repo, ledger: &AdvisoryLedger) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(ledger)?;
    ensure!(bytes.len() <= 512 * 1024, "oversized advisory ledger");
    atomic(&repo.state_dir, FILE, &bytes)
}

fn osv_vuln(agent: &ureq::Agent, id: &str) -> Result<OsvVulnInput> {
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
    Ok(OsvVulnInput {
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

pub fn scan_repo(
    repo: &Repo,
    model: Option<&mut dyn FnMut(Value) -> Result<Value>>,
    runtime: Option<Runtime>,
    force: bool,
) -> Result<AdvisoryLedger> {
    let base = repo.base()?;
    let (lock_hash, packages) = collect_locked(repo, &base.head)?;
    if !force
        && let Some(existing) = load_ledger(repo)?
        && existing.lock_hash == lock_hash
    {
        return Ok(existing);
    }
    let records = batch_records(&packages)?;
    let mut items = dedup_advisories(records);
    if let Some(caller) = model
        && !items.is_empty()
        && let Ok(inv) = repo.discover(runtime)
        && let Some(rt) = runtime.or_else(|| inv.choices.first().map(|c| c.runtime))
        && let Ok(plan) = repo.plan(inv, rt, "", 0)
        && let Ok(snapshot) = repo.snapshot(&plan)
    {
        struct FnModel<'a>(&'a mut dyn FnMut(Value) -> Result<Value>);
        impl Model for FnModel<'_> {
            fn complete(&mut self, request: Value) -> Result<Value> {
                (self.0)(request)
            }
        }
        let mut wrapped = FnModel(caller);
        for item in &mut items {
            let mut meter = Meter::default();
            if let Ok((reachable, reason)) =
                check_reachability(&mut wrapped, item, &plan, &snapshot, &mut meter)
            {
                item.reachable = Some(reachable);
                item.reason = reason;
            } else {
                item.reachable = Some(true);
            }
        }
    }
    let ledger = AdvisoryLedger {
        head: base.head,
        lock_hash,
        scanned_ms: now_ms()?,
        packages_scanned: packages.len(),
        items,
    };
    save_ledger(repo, &ledger)?;
    Ok(ledger)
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
            let Some(results) = body["results"].as_array() else {
                continue;
            };
            for (pkg, res) in chunk.iter().zip(results.iter()) {
                let Some(vulns) = res["vulns"].as_array() else {
                    continue;
                };
                for vuln in vulns {
                    if records.len() >= ADVISORIES_MAX {
                        break;
                    }
                    let Some(id) = vuln["id"].as_str() else {
                        continue;
                    };
                    if !fetched_ids.insert((pkg.name.clone(), id.to_owned())) {
                        continue;
                    }
                    if let Ok(entry) = osv_vuln(&agent, id)
                        && let Some(rec) = classify_osv(pkg, &entry)
                    {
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
