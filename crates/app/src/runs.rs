use crate::ends::End;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use symbiote_core::Outcome;
use symbiote_engine::Repo;

const RUNS_MAX: usize = 16 * 1024;
const STEPS_MAX: usize = 128;
const SHORT_CHARS_MAX: usize = 320;
const NOTE_CHARS_MAX: usize = 2400;
const NEAR_MAX: usize = 64;
const _: () = {
    assert!(STEPS_MAX < RUNS_MAX);
    assert!(SHORT_CHARS_MAX > 80);
};

#[derive(Clone, Debug, Serialize)]
pub struct Part {
    pub model: String,
    pub usd: f64,
    pub ms: u64,
    pub said: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Step {
    pub action: String,
    pub started_ms: u64,
    pub ms: Option<u64>,
    pub result: String,
    pub reason: Option<String>,
    pub model: Option<String>,
    pub usd: f64,
    pub tokens: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Run {
    pub id: u64,
    pub row: Option<u64>,
    pub about: Option<u64>,
    pub file: String,
    pub home: String,
    pub lens: String,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub end: End,
    pub merged: bool,
    pub with: Vec<u64>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub pile: Value,
    pub title: Option<String>,
    pub severity: Option<String>,
    pub story: Option<String>,
    pub test: Option<String>,
    pub steps: Vec<Step>,
    pub earlier: Vec<Step>,
    pub hunt_usd: f64,
    pub noted: bool,
    #[serde(skip)]
    pub note: Option<String>,
    #[serde(skip)]
    pub near: Vec<String>,
}

#[derive(Default)]
pub struct Runs {
    written: u64,
    unreadable: BTreeSet<u64>,
    pub has_moved: bool,
    pub kept: BTreeMap<u64, (u64, Run)>,
    pub active: Vec<u64>,
}

type Shares = BTreeMap<u64, u64>;

fn bug_of(trace: &Value) -> Option<u64> {
    trace["run"]["bug"].as_u64()
}

fn text(value: &Value) -> Option<String> {
    let found = value.as_str().filter(|text| !text.is_empty())?;
    let short: String = found.chars().take(SHORT_CHARS_MAX).collect();
    assert!(!short.is_empty());
    assert!(short.len() <= found.len());
    Some(short)
}

fn price(meter: &Value) -> Option<f64> {
    let is_sound = |usd: &f64| usd.is_finite() && *usd >= 0.0;
    let divided = meter["estimated_nano_usd"].as_f64().map(|nano| nano / 1e9);
    let told = divided.filter(is_sound);
    let usd = told.or_else(|| meter["reported_usd"].as_f64().filter(is_sound));
    assert!(usd.is_none_or(f64::is_finite));
    assert!(usd.is_none_or(|usd| usd >= 0.0));
    usd
}

fn is_kept_vote(call: &Value) -> bool {
    let is_vote = matches!(call["reason"].as_str(), Some("approved" | "rejected"));
    let told = ["request", "input_tokens", "output_tokens"];
    let is_asked = told.iter().any(|key| call[key].is_u64()) || price(call).is_some();
    assert!(told.len() == 3);
    is_vote && !is_asked
}

fn parts(meter: &Value, model: Option<&str>) -> Vec<Part> {
    let calls = meter["calls"].as_array().map_or(&[][..], Vec::as_slice);
    let mut parts: Vec<Part> = Vec::new();
    for call in calls.iter().filter(|call| !is_kept_vote(call)) {
        let is_priced = price(call).is_some_and(|usd| usd > 0.0);
        let named = text(&call["model"]);
        let Some(model) = named.or_else(|| is_priced.then(|| "Unknown".into())) else {
            continue;
        };
        let nr = parts.iter().position(|part| part.model == model);
        let nr = nr.unwrap_or_else(|| {
            let (usd, ms, said) = (0.0, 0, None);
            parts.push(Part {
                model,
                usd,
                ms,
                said,
            });
            parts.len() - 1
        });
        let part = &mut parts[nr];
        part.usd += price(call).unwrap_or(0.0);
        let ms = call["duration_ms"].as_u64().unwrap_or(0);
        part.ms = part.ms.saturating_add(ms);
        let is_long = call["finish_reason"] == "length";
        part.said = text(&call["reason"]).or_else(|| is_long.then(|| "length".into()));
    }
    assert!(parts.len() <= calls.len());
    assert!(parts.iter().all(|part| part.usd >= 0.0));
    if parts.len() == 1 && model == Some(&*parts[0].model) {
        parts.clear();
    }
    parts
}

fn spent(meter: &Value) -> f64 {
    let calls = meter["calls"].as_array();
    let usd = calls
        .filter(|calls| !calls.is_empty())
        .map_or_else(
            || price(meter),
            |calls| Some(calls.iter().filter_map(price).sum::<f64>()),
        )
        .unwrap_or(0.0);
    assert!(usd.is_finite());
    assert!(usd >= 0.0);
    usd
}

fn tokens(meter: &Value) -> u64 {
    let own = |m: &Value| {
        let told = |key: &str| m[key].as_u64().unwrap_or(0);
        told("input_tokens").saturating_add(told("output_tokens"))
    };
    let calls: u64 = meter["calls"].as_array().map_or(0, |calls| {
        calls.iter().map(own).fold(0, u64::saturating_add)
    });
    let all = calls.max(own(meter));
    assert!(all >= calls);
    assert!(all >= own(meter));
    all
}

fn step(stage: &Value) -> Step {
    let meter = &stage["meter"];
    let model = text(&meter["model"]).or_else(|| {
        meter["calls"]
            .as_array()
            .and_then(|calls| calls.iter().find_map(|call| text(&call["model"])))
    });
    let step = Step {
        action: text(&stage["action"]).unwrap_or_default(),
        started_ms: stage["started_ms"].as_u64().unwrap_or(0),
        ms: stage["duration_ms"].as_u64(),
        result: text(&stage["result"]).unwrap_or_default(),
        reason: text(&meter["reason"]),
        parts: parts(meter, model.as_deref()),
        model,
        usd: spent(meter),
        tokens: tokens(meter),
    };
    assert!(step.usd >= 0.0);
    assert!(step.action.len() <= SHORT_CHARS_MAX * 4);
    step
}

fn home(target: &str, changed: &Value, evidence: &str) -> String {
    assert!(!target.is_empty());
    let odd = |c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '/' | '-');
    let cited: Vec<&str> = evidence
        .split(odd)
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| word.contains('/') && word.contains('.'))
        .collect();
    let changed = changed.as_array();
    let fixed = cited
        .iter()
        .find(|word| changed.is_some_and(|list| list.iter().any(|each| each == **word)));
    let found = fixed.copied().unwrap_or(if cited.contains(&target) {
        target
    } else {
        cited.first().copied().unwrap_or(target)
    });
    assert!(!found.is_empty());
    found.to_owned()
}

fn near(trace: &Value) -> Vec<String> {
    let stages = trace["stages"].as_array();
    let reads = |meter: &Value| meter["reads"].as_array().cloned().unwrap_or_default();
    let mut out: Vec<String> = stages
        .into_iter()
        .flatten()
        .flat_map(|stage| {
            let calls = stage["meter"]["calls"].as_array();
            let calls = calls.into_iter().flatten().flat_map(reads);
            calls.chain(reads(&stage["meter"])).collect::<Vec<_>>()
        })
        .chain(trace["changed"].as_array().cloned().unwrap_or_default())
        .filter_map(|read| {
            let read = read.as_str()?;
            let path = read.split('@').next().unwrap_or(read);
            (!path.is_empty() && !path.starts_with('?')).then(|| path.to_owned())
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out.truncate(NEAR_MAX);
    assert!(out.len() <= NEAR_MAX);
    assert!(out.iter().all(|path| !path.is_empty()));
    out
}

fn companions(proof: &Value) -> Vec<u64> {
    let lists = [
        &proof["candidate"]["proof"]["rest"],
        &proof["proof"]["rest"],
        &proof["rest"],
    ];
    let rest = lists.into_iter().find_map(Value::as_array);
    let runs = rest.into_iter().flatten();
    let runs: Vec<u64> = runs.filter_map(|one| one["run"].as_u64()).collect();
    assert!(runs.len() <= rest.map_or(0, Vec::len));
    assert!(runs.iter().all(|run| *run > 0));
    runs
}

fn last_reason(steps: &[Step]) -> &str {
    assert!(steps.len() <= STEPS_MAX);
    let is_bad = |step: &&Step| matches!(&*step.result, "error" | "interrupted");
    let last = steps.iter().rfind(is_bad).or(steps.last());
    last.and_then(|step| step.reason.as_deref())
        .unwrap_or_default()
}

fn name_of(test: &str) -> String {
    assert!(!test.is_empty());
    let mut name = DefaultHasher::new();
    test.hash(&mut name);
    let name = format!("{:x}", name.finish());
    assert!(name.len() <= 16);
    name
}

#[derive(Deserialize)]
struct Head {
    id: u64,
    target: String,
}

fn summary(trace: &Value, proof: &Value, hunt_nano_usd: u64) -> Result<Run> {
    let head = Head::deserialize(&trace["run"])?;
    ensure!(!head.target.is_empty(), "run without a file");
    let title = text(&trace["title"]);
    let claim = [
        &proof["candidate"]["proof"]["claim"],
        &proof["proof"]["claim"],
        &proof["claim"],
    ]
    .into_iter()
    .find(|claim| claim.is_object())
    .unwrap_or(&Value::Null);
    let [steps, earlier] = ["stages", "prior_attempts"].map(|list| {
        let stages = trace[list].as_array().into_iter().flatten();
        stages.take(STEPS_MAX).map(step).collect::<Vec<_>>()
    });
    assert!(steps.len() <= STEPS_MAX);
    assert!(earlier.len() <= STEPS_MAX);
    assert!(head.id < u64::MAX);
    let note: Option<String> = trace["covered"]
        .as_str()
        .filter(|note| !note.is_empty())
        .map(|note| note.chars().take(NOTE_CHARS_MAX).collect());
    let evidence = claim["evidence"].as_str().unwrap_or_default();
    let marked = trace["feedback"].as_str();
    let reason = marked.unwrap_or_else(|| last_reason(&steps));
    let outcome: Option<Outcome> = Option::deserialize(&trace["outcome"])?;
    Ok(Run {
        id: head.id,
        row: trace["run"]["bug"].as_u64(),
        about: trace["run"]["row"].as_u64(),
        home: home(&head.target, &trace["changed"], evidence),
        file: head.target,
        lens: text(&trace["lens"]).unwrap_or_default(),
        started_ms: trace["started_ms"].as_u64().unwrap_or(0),
        finished_ms: trace["finished_ms"].as_u64(),
        end: End::of(outcome, reason),
        merged: outcome == Some(Outcome::Landed),
        with: companions(proof),
        pile: trace["pile"].clone(),
        title,
        severity: text(&claim["severity"]),
        story: text(&claim["claim"]),
        test: claim["probe"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(name_of),
        steps,
        earlier,
        hunt_usd: hunt_nano_usd as f64 / 1e9,
        noted: note.is_some(),
        note,
        near: near(trace),
    })
}

impl Run {
    pub fn is_near(&self, from_ms: u64) -> bool {
        assert!(self.id > 0);
        assert!(!self.file.is_empty());
        self.finished_ms.is_none_or(|ended_ms| ended_ms >= from_ms)
    }

    pub fn lean(&self) -> Self {
        assert!(self.steps.len() <= STEPS_MAX);
        assert!(self.earlier.len() <= STEPS_MAX);
        let bare = |step: &Step| Step {
            action: step.action.clone(),
            started_ms: step.started_ms,
            ms: step.ms,
            result: step.result.clone(),
            reason: None,
            model: None,
            usd: 0.0,
            tokens: 0,
            parts: vec![],
        };
        Self {
            file: self.file.clone(),
            home: self.home.clone(),
            lens: String::new(),
            with: self.with.clone(),
            pile: self.pile.clone(),
            title: self.title.clone(),
            severity: None,
            story: None,
            test: self.test.clone(),
            steps: self.steps.iter().map(bare).collect(),
            earlier: self.earlier.iter().map(bare).collect(),
            note: None,
            near: vec![],
            ..*self
        }
    }
}

impl Runs {
    fn working(&self, repo: &Repo) -> Result<Vec<u64>> {
        let working = repo.working()?;
        let is_over = |id: &u64| {
            self.kept
                .get(id)
                .is_some_and(|run| run.1.finished_ms.is_some())
        };
        let ids = working.iter().map(|job| job.id);
        let mut ids: Vec<u64> = ids.filter(|id| !is_over(id)).collect();
        ids.sort_unstable();
        assert!(ids.is_sorted());
        assert!(ids.len() <= STEPS_MAX);
        Ok(ids)
    }

    fn keep(
        &mut self,
        version: u64,
        (trace, proof): (&Value, &Value),
        shares: &Shares,
    ) -> Result<()> {
        assert!(version > 0);
        let id = trace["run"]["id"]
            .as_u64()
            .context("a run without a number")?;
        let bug = bug_of(trace);
        let share = bug.and_then(|bug| shares.get(&bug)).copied();
        match summary(trace, proof, share.unwrap_or_default()) {
            Ok(run) => {
                assert_eq!(run.id, id);
                self.unreadable.remove(&id);
                self.kept.insert(id, (version, run));
            }
            Err(error) => {
                eprintln!("run {id} can't be shown: {error:#}");
                self.unreadable.insert(id);
            }
        }
        self.has_moved = true;
        Ok(())
    }

    pub fn poll(&mut self, repo: &Repo, version: u64) -> Result<()> {
        for _ in 0..RUNS_MAX {
            let fresh = repo.written(self.written)?;
            let Some((last, ..)) = fresh.last() else {
                break;
            };
            assert!(*last > self.written);
            let bugs: Vec<u64> = fresh.iter().filter_map(|(_, run, _)| bug_of(run)).collect();
            let shares = repo.hunt_shares(&bugs)?;
            for (at, trace, proof) in &fresh {
                self.keep(version, (trace, proof), &shares)?;
                self.written = *at;
            }
            while self.kept.len() > RUNS_MAX {
                self.kept.pop_first();
            }
        }
        let active = self.working(repo)?;
        self.has_moved |= active != self.active;
        self.active = active;
        assert!(self.active.len() <= STEPS_MAX);
        assert!(self.kept.len() <= RUNS_MAX);
        let lost = &self.unreadable;
        ensure!(lost.is_empty(), "the runs {lost:?} can't be shown");
        Ok(())
    }
}
