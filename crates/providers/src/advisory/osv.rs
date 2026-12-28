use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;
use symbiote_core::advisory::{
    ADVISORIES_MAX, AdvisoryRecord, LOCKED_PACKAGES_MAX, LockedPackage, classify,
};
use symbiote_engine::advisory::{AdvisorySource, BATCH_MAX, Page, Query, Report, named};
use ureq::Body;
use ureq::http::Response;

const OSV_URL: &str = "https://api.osv.dev/v1";
const OSV_TIMEOUT_SECS: u64 = 30;
const OSV_BYTES_MAX: u64 = 2 * 1024 * 1024;
const _: () = {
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

fn report(agent: &ureq::Agent, id: &str) -> Result<Report> {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte);
    ensure!(!id.is_empty() && id.bytes().all(is_plain), "strange OSV id");
    assert!(!id.contains('/'));
    let answer = agent.get(format!("{OSV_URL}/vulns/{id}")).call();
    let report: Report = read(answer.context("OSV vuln fetch failed")?)?;
    ensure!(report.id == id, "OSV answered with another record");
    assert!(!report.id.is_empty());
    Ok(report)
}

fn read<T: DeserializeOwned>(mut answer: Response<Body>) -> Result<T> {
    let status = answer.status();
    ensure!(status.is_success(), "OSV HTTP {}", status.as_u16());
    assert!(!status.is_server_error());
    assert!(!status.is_redirection());
    let body = answer.body_mut().with_config().limit(OSV_BYTES_MAX);
    body.read_json().context("invalid OSV JSON")
}

fn batch_records(packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(OSV_TIMEOUT_SECS)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(cfg);
    let mut known: BTreeMap<String, Report> = BTreeMap::new();
    let mut entries: BTreeMap<&LockedPackage, Vec<_>> = BTreeMap::new();
    for (package, id) in named(packages, |batch| query_batch(&agent, batch))? {
        if !known.contains_key(&id) {
            known.insert(id.clone(), report(&agent, &id)?);
        }
        entries
            .entry(package)
            .or_default()
            .extend(known[&id].about(package));
    }
    let records = entries
        .into_iter()
        .flat_map(|(package, entries)| classify(package, entries));
    let records: Vec<_> = records.collect();
    assert!(records.len() <= ADVISORIES_MAX);
    assert!(known.len() <= ADVISORIES_MAX);
    Ok(records)
}

#[derive(Deserialize)]
struct Answers {
    results: Vec<Answer>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    vulns: Vec<Vuln>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Vuln {
    id: String,
}

fn query_batch(agent: &ureq::Agent, batch: &[Query]) -> Result<Vec<Page>> {
    assert!(!batch.is_empty());
    assert!(batch.len() <= BATCH_MAX);
    let query = |(package, page): &Query| {
        json!({
            "package": {"name": package.name, "ecosystem": package.ecosystem},
            "version": package.version,
            "page_token": page,
        })
    };
    let queries: Vec<_> = batch.iter().map(query).collect();
    let url = format!("{OSV_URL}/querybatch");
    let answer = agent.post(url).send_json(json!({"queries": queries}));
    let answers: Answers = read(answer.context("OSV batch query failed")?)?;
    let page = |answer: Answer| Page {
        ids: answer.vulns.into_iter().map(|vuln| vuln.id).collect(),
        next: answer.next_page_token,
    };
    Ok(answers.results.into_iter().map(page).collect())
}
