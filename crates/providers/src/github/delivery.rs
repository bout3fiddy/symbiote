use super::{
    Access,
    wire::{Api, failed as lost, read},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use symbiote_core::accept::{Gate, Merge, may_rerun};
use symbiote_engine::acceptance::{Bundle, Checks, Parked, Policy, Refusal, Remote, SignIn};

const SUITES_MAX: usize = 8;
const FAILED_JOBS_MAX: usize = 3;
const SYMPTOMS_MAX: usize = 24;
const SYMPTOM_CHARS_MAX: usize = 200;
const FAILURE_HEADS: [&str; 5] = ["(fail)", "not ok", "--- FAIL", "FAILED ", "thread '"];
const BLOCK_ENDS: [&str; 7] = [
    "(pass)",
    "(fail)",
    "(skip)",
    "✓",
    "##[",
    "attachment",
    "Usage:",
];
const PAGE_MAX: usize = 100;
const PARKED_MAX: usize = 256;
const SHA_BYTES: usize = 40;
const BRANCH_SUFFIX_BYTES: usize = 12;
const _: () = {
    assert!(PAGE_MAX <= 100);
    assert!(SUITES_MAX <= PAGE_MAX);
    assert!(SUITES_MAX * PAGE_MAX <= 1_000);
    assert!(BRANCH_SUFFIX_BYTES < SHA_BYTES);
};

#[derive(Clone)]
pub struct Github {
    pub(super) api: Api,
    pub(super) token: String,
    snapshot: BTreeMap<(u64, String), Arc<Value>>,
    logs: BTreeMap<(u64, u64), Option<Arc<Diagnostics>>>,
    watching: bool,
    incomplete: bool,
    parked: Arc<[AtomicU64; PARKED_MAX]>,
}

struct Diagnostics {
    failure: Refusal,
    first: String,
}

fn diagnostics(log: &str) -> Diagnostics {
    let [lines, tests] = symptoms(log);
    let last = log.lines().next_back().unwrap_or_default();
    let first = lines.first().cloned().unwrap_or_else(|| plain(last));
    let tail = log.lines().rev().take(SYMPTOMS_MAX).map(plain);
    let mut tail: Vec<_> = tail.collect();
    tail.reverse();
    let text = [lines, tail].concat().join("\n");
    assert!(tests.len() <= SYMPTOMS_MAX);
    assert!(first.chars().count() <= SYMPTOM_CHARS_MAX);
    Diagnostics {
        failure: Refusal { text, tests },
        first,
    }
}

fn endpoint(policy: &Policy, path: &str) -> Result<String> {
    policy.validate()?;
    let repo = format!("https://api.github.com/repos/{}", policy.repository);
    let url = if path.is_empty() {
        repo.clone()
    } else {
        format!("{repo}/{path}")
    };
    assert!(url.starts_with("https://api.github.com/repos/"));
    assert!(url.ends_with(path));
    assert!(!url.contains('#'));
    assert!(!url.contains("/../"));
    Ok(url)
}

fn candidate_ref(p: &Policy, branch: &str) -> Result<String> {
    let (id, suffix) = branch
        .strip_prefix("symbiote/")
        .and_then(|value| value.split_once('-'))
        .context("invalid candidate branch")?;
    ensure!(
        id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0),
        "invalid candidate number"
    );
    ensure!(
        suffix.len() == BRANCH_SUFFIX_BYTES && suffix.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid candidate revision"
    );
    let name = format!("refs/heads/{branch}");
    assert!(name.starts_with("refs/heads/symbiote/"));
    assert_ne!(name, format!("refs/heads/{}", p.branch));
    Ok(name)
}

fn revision(value: &str) -> Result<&str> {
    ensure!(
        value.len() == SHA_BYTES && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid GitHub revision"
    );
    Ok(value)
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    assert!(!name.is_empty());
    v[name].as_str().context("missing GitHub field")
}

fn matches_commit(commit: &Value, tree: &str, base: &str) -> Result<()> {
    revision(tree)?;
    revision(base)?;
    ensure!(
        commit["tree"]["sha"] == tree
            && commit["parents"]
                .as_array()
                .is_some_and(|v| v.len() == 1 && v[0]["sha"] == base),
        "incorrect staged tree or parent"
    );
    Ok(())
}

fn plain(line: &str) -> String {
    let mut parts = line.split('\u{1b}');
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        text += part.split_once('m').map_or("", |(_, rest)| rest);
    }
    let stamped = text.split_once("Z ").filter(|(at, _)| !at.contains(' '));
    let text = stamped.map_or(text.as_str(), |(_, rest)| rest);
    let text: String = text.trim().chars().take(SYMPTOM_CHARS_MAX).collect();
    assert!(!text.contains('\u{1b}'));
    text
}

pub fn symptoms(log: &str) -> [Vec<String>; 2] {
    assert!(log.len() as u64 <= super::wire::RESPONSE_BYTES_MAX);
    let lines: Vec<String> = log.lines().map(plain).filter(|l| !l.is_empty()).collect();
    let ends = |line: &String| BLOCK_ENDS.iter().any(|end| line.starts_with(end));
    let heads = |line: &str| {
        let number = line.split_once(") ").map_or("", |(number, _)| number);
        FAILURE_HEADS.iter().any(|head| line.starts_with(head))
            || !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
    };
    let bare = |line: &str| line.trim_end_matches(['─', ' ']).to_owned();
    let retried = lines.iter().skip_while(|line| !line.ends_with(" flaky"));
    let retried = retried.skip(1).take_while(|line| line.contains(" › "));
    let flaky: Vec<String> = retried.map(|line| bare(line)).collect();
    let mut told: Vec<&String> = Vec::new();
    let mut tests: Vec<String> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let block = if line.starts_with("(fail)") {
            let start = lines[..at].iter().rposition(ends).map_or(0, |end| end + 1);
            &lines[start.max(at.saturating_sub(SYMPTOMS_MAX))..at]
        } else if heads(line) && !flaky.iter().any(|name| line.contains(name)) {
            let rest = &lines[at + 1..];
            let next = rest.iter().position(|line| ends(line) || heads(line));
            &rest[..next.unwrap_or(rest.len())]
        } else {
            continue;
        };
        if !told.contains(&line) {
            told.push(line);
            told.extend(block);
            tests.push(bare(line).replace(|c: char| c.is_ascii_digit(), ""));
        }
    }
    if told.is_empty() {
        let errors = lines.iter().filter(|l| l.to_lowercase().contains("error"));
        told = errors.rev().take(SYMPTOMS_MAX / 2).collect();
        told.reverse();
    }
    told.truncate(SYMPTOMS_MAX);
    tests.truncate(SYMPTOMS_MAX);
    assert!(told.len() <= SYMPTOMS_MAX);
    [told.into_iter().cloned().collect(), tests]
}

fn page<'a>(v: &'a Value, name: &str) -> Result<&'a [Value]> {
    assert!(matches!(
        name,
        "check_runs" | "check_suites" | "workflow_runs" | "jobs"
    ));
    let list = v[name].as_array().context("missing GitHub check list")?;
    ensure!(
        list.len() <= PAGE_MAX && v["total_count"] == list.len(),
        "incomplete GitHub checks"
    );
    Ok(list)
}

fn latest_workflow(runs: &[Value], suite: &Value) -> Option<(u64, bool)> {
    assert!(runs.len() <= SUITES_MAX);
    let at = runs
        .iter()
        .position(|run| run["check_suite_id"] == suite["id"])?;
    let workflow = runs[at]["workflow_id"].as_u64()?;
    assert!(workflow > 0);
    let older = runs[..at].iter().any(|r| r["workflow_id"] == workflow);
    let completed = runs[at]["status"] == "completed" && suite["conclusion"] != "cancelled";
    let resolved = matches!(runs[at]["conclusion"].as_str(), Some("success" | "failure"));
    (!older).then_some((workflow, completed && resolved))
}

fn finish_results(mut results: Checks) -> Checks {
    let failed = &results.failed;
    let passed = &mut results.passed;
    passed.retain(|name| !failed.contains_key(name));
    assert!(failed.keys().all(|key| !passed.contains(key)));
    assert!(failed.len() <= SUITES_MAX * PAGE_MAX);
    assert!(passed.len() <= SUITES_MAX * PAGE_MAX);
    results
}

pub fn suite_gate(suite: &Value, is_main: bool) -> Gate {
    let is_unused = suite["conclusion"] == "cancelled" && suite["latest_check_runs_count"] == 0;
    assert!(suite.is_object());
    let gate = match suite["conclusion"] == "success" {
        _ if suite["status"] != "completed" => Gate::Running,
        true => Gate::Passed,
        false if is_main && is_unused => Gate::Missing,
        false => Gate::Failed,
    };
    assert!(is_main || gate != Gate::Missing);
    gate
}

impl Github {
    pub fn open() -> Result<Self> {
        Access::default().open()
    }

    pub fn over(agent: ureq::Agent, token: &str) -> Self {
        assert!(token.starts_with("ghu_"));
        assert!(token.bytes().all(|b| b.is_ascii_graphic()));
        Self {
            api: Api(agent),
            token: token.to_owned(),
            snapshot: BTreeMap::new(),
            logs: BTreeMap::new(),
            watching: false,
            incomplete: false,
            parked: Arc::new(std::array::from_fn(|_| AtomicU64::new(0))),
        }
    }

    fn get(&self, policy: &Policy, path: &str) -> Result<Value> {
        assert!(self.token.starts_with("ghu_"));
        assert!(!path.starts_with('/'));
        read(
            self.api
                .0
                .get(endpoint(policy, path)?)
                .header("Authorization", format!("Bearer {}", self.token))
                .call(),
        )
    }

    fn default_head(&self, p: &Policy) -> Result<String> {
        let branch = self.get(p, &format!("branches/{}", p.branch))?;
        ensure!(
            branch["protected"] == true && branch["name"] == p.branch,
            "expected protected default branch"
        );
        Ok(revision(field(&branch["commit"], "sha")?)?.into())
    }

    fn stamp(&mut self, p: &Policy, parked: Parked<'_>) -> Result<u64> {
        assert_eq!(parked.head == parked.base, parked.id == 0);
        assert!(p.repository_id > 0);
        let mut stamp = DefaultHasher::new();
        p.hash(&mut stamp);
        parked.hash(&mut stamp);
        for at in [parked.head, parked.base] {
            self.suites(p, at)?.hash(&mut stamp);
        }
        Ok(stamp.finish())
    }

    fn once(&mut self, p: &Policy, path: &str) -> Result<Arc<Value>> {
        assert!(
            path.starts_with("commits/")
                || path.starts_with("check-suites/")
                || path.starts_with("actions/runs")
        );
        let key = (p.repository_id, path.to_owned());
        if let Some(data) = self.snapshot.get(&key) {
            return Ok(data.clone());
        }
        let data = Arc::new(self.get(p, path)?);
        assert!(self.snapshot.insert(key, data.clone()).is_none());
        Ok(data)
    }

    fn suites(&mut self, p: &Policy, head: &str) -> Result<Arc<Value>> {
        revision(head)?;
        let data = self.once(
            p,
            &format!(
                "commits/{head}/check-suites?app_id={}&per_page={PAGE_MAX}",
                p.app_id
            ),
        )?;
        let all = page(&data, "check_suites")?;
        ensure!(all.len() <= SUITES_MAX, "too many check suites");
        assert!(all.len() <= PAGE_MAX);
        assert!(p.app_id > 0);
        Ok(data)
    }

    fn jobs(&mut self, p: &Policy, head: &str, suite: &Value) -> Result<Arc<Value>> {
        let id = suite["id"].as_u64().context("missing suite id")?;
        let data = self.once(
            p,
            &format!("check-suites/{id}/check-runs?filter=latest&per_page={PAGE_MAX}"),
        )?;
        let jobs = page(&data, "check_runs")?;
        ensure!(
            suite["latest_check_runs_count"] == jobs.len(),
            "check list changed"
        );
        for job in jobs {
            ensure!(
                job["head_sha"] == head
                    && job["app"]["id"] == p.app_id
                    && job["check_suite"]["id"] == id,
                "unexpected check source"
            );
        }
        assert!(jobs.len() <= PAGE_MAX);
        assert_eq!(suite["head_sha"], head);
        Ok(data)
    }

    fn workflow_list(&mut self, p: &Policy, branch: &str, head: &str) -> Result<Arc<Value>> {
        revision(head)?;
        if branch != p.branch {
            candidate_ref(p, branch)?;
        }
        assert!(!branch.is_empty());
        let query = format!("actions/runs?head_sha={head}&branch={branch}&per_page={PAGE_MAX}");
        let data = self.once(p, &query)?;
        page(&data, "workflow_runs")?;
        Ok(data)
    }

    fn runs(&mut self, p: &Policy, branch: &str, head: &str) -> Result<Arc<Value>> {
        let data = self.workflow_list(p, branch, head)?;
        let runs = page(&data, "workflow_runs")?;
        ensure!(runs.len() <= SUITES_MAX, "too many workflow runs");
        let mut suites = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for run in runs.iter() {
            let positive = |key: &str| run[key].as_u64().filter(|&id| id > 0);
            positive("workflow_id").context("missing workflow id")?;
            let suite = positive("check_suite_id").context("missing workflow suite")?;
            let id = positive("id").context("missing workflow run")?;
            ensure!(suites.insert(suite), "ambiguous workflow suite");
            ensure!(ids.insert(id), "ambiguous workflow run");
        }
        assert_eq!(suites.len(), runs.len());
        assert_eq!(ids.len(), runs.len());
        ensure!(
            runs.iter()
                .all(|r| r["head_sha"] == head && r["head_branch"] == branch),
            "unexpected workflow run"
        );
        Ok(data)
    }

    fn failures(
        &mut self,
        policy: &Policy,
        runs: &[Value],
        earlier: &[&str],
    ) -> Result<(usize, BTreeMap<String, Value>)> {
        let run = &runs[0];
        assert_eq!(run["conclusion"], "failure");
        let mut current = BTreeSet::new();
        let mut previous = BTreeMap::new();
        'history: for index in 0..=earlier.len() {
            let data;
            let batch = if index == 0 {
                runs
            } else {
                data = self.runs(policy, &policy.branch, earlier[index - 1])?;
                page(&data, "workflow_runs")?
            };
            for past in batch {
                if past["workflow_id"] != run["workflow_id"] {
                    continue;
                }
                let id = past["id"].as_u64().context("missing run id")?;
                let attempts = past["run_attempt"].as_u64().context("missing attempt")?;
                for n in (1..=attempts).rev() {
                    let latest = run["id"] == id && n == attempts;
                    let path = format!("actions/runs/{id}/attempts/{n}/jobs?per_page={PAGE_MAX}");
                    for job in page(self.once(policy, &path)?.as_ref(), "jobs")? {
                        let failed = job["conclusion"] == "failure";
                        let cancelled = n == attempts && past["conclusion"] == "cancelled";
                        if job["head_sha"] != past["head_sha"]
                            || !failed && (cancelled || job["conclusion"] != "success")
                        {
                            continue;
                        }
                        let name = field(job, "name")?;
                        if latest && failed {
                            current.insert(name.to_owned());
                        } else if !latest && current.contains(name) {
                            previous
                                .entry(name.to_owned())
                                .or_insert_with(|| job.clone());
                        }
                    }
                    if previous.len() == current.len() {
                        break 'history;
                    }
                }
            }
        }
        assert!(previous.keys().all(|job| current.contains(job)));
        previous.retain(|_, job| job["conclusion"] == "failure");
        Ok((current.len(), previous))
    }

    fn confirmed(
        &mut self,
        p: &Policy,
        head: &str,
        runs: &[Value],
        failed: BTreeMap<String, Value>,
    ) -> Result<Option<Checks>> {
        let names = Checks::default();
        let other = failed.is_empty().then_some(&names);
        let mut now = self.read_results(p, &p.branch, head, other, runs, false)?;
        now.failed.retain(|name, _| failed.contains_key(name));
        assert!(now.failed.len() <= failed.len());
        for (index, (name, why)) in now.failed.iter_mut().enumerate() {
            let previous = field(&failed[name], "head_sha")?;
            if previous != head {
                now.previous_failures.insert(name.clone(), previous.into());
            }
            if index >= FAILED_JOBS_MAX {
                continue;
            }
            let job = &failed[name];
            let log = job["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .and_then(|id| self.diagnostics(p, id));
            let previous = log.as_ref().map(|d| d.first.clone()).or_else(|| {
                job["output"]["summary"]
                    .as_str()
                    .map(|text| diagnostics(text).first)
            });
            if let Some(previous) = previous {
                let latest = why.text.lines().next().unwrap_or_default();
                if !previous.is_empty() && previous != latest {
                    why.text += &format!("\nEarlier failure\n{previous}\nLatest failure\n{latest}");
                }
            }
        }
        let prior = &now.previous_failures;
        assert!(prior.keys().all(|name| now.failed.contains_key(name)));
        assert!(prior.values().all(|revision| revision != head));
        Ok(Some(now))
    }

    fn read_results(
        &mut self,
        p: &Policy,
        branch: &str,
        head: &str,
        other: Option<&Checks>,
        runs: &[Value],
        comparison: bool,
    ) -> Result<Checks> {
        let data = self.suites(p, head)?;
        let suites = page(&data, "check_suites")?;
        let mut results = Checks::default();
        for suite in suites.iter().filter(|s| s["head_branch"] == branch) {
            ensure!(
                suite["head_sha"] == head && suite["app"]["id"] == p.app_id,
                "unexpected check suite"
            );
            let Some((workflow, resolved)) = latest_workflow(runs, suite) else {
                self.incomplete |= !runs.iter().any(|r| r["check_suite_id"] == suite["id"]);
                continue;
            };
            if comparison
                && (!resolved
                    || suite["status"] != "completed"
                    || !matches!(suite["conclusion"].as_str(), Some("success" | "failure")))
            {
                self.incomplete = true;
                continue;
            }
            let data = self.jobs(p, head, suite)?;
            let (mut read, mut seen) = (0, BTreeSet::new());
            for job in page(&data, "check_runs")? {
                let name = field(job, "name")?;
                let key = format!("{workflow} / {name}");
                let (unique, completed) = (seen.insert(name), job["status"] == "completed");
                let end = job["conclusion"].as_str();
                let verdict = matches!(end, Some("success" | "failure" | "skipped"));
                if !name.trim().is_empty() && (!unique || !completed || !verdict) {
                    results.unsettled.insert(key.clone());
                }
                if comparison && !unique {
                    results.passed.remove(&key);
                    self.incomplete = true;
                }
                if name.trim().is_empty() || !completed {
                    self.incomplete |= comparison;
                    continue;
                }
                if resolved && end == Some("success") && (!comparison || unique) {
                    results.passed.insert(key);
                    continue;
                }
                if end != Some("failure") {
                    continue;
                }
                if other.is_some_and(|checks| {
                    checks.failed.get(&key).is_none_or(|f| f.tests.is_empty())
                }) {
                    results.failed.entry(key).or_default();
                    continue;
                }
                let failure = self.failure(p, job, read)?;
                read += 1;
                results.failed.insert(key, failure);
            }
        }
        assert!(results.unsettled.len() <= SUITES_MAX * PAGE_MAX);
        assert!(results.previous_failures.is_empty());
        Ok(finish_results(results))
    }

    fn failure(&mut self, p: &Policy, job: &Value, read: usize) -> Result<Refusal> {
        let id = job["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .context("missing job id")?;
        assert_eq!(job["conclusion"], "failure");
        assert!(read < PAGE_MAX);
        if read < FAILED_JOBS_MAX
            && let Some(data) = self.diagnostics(p, id)
        {
            return Ok(Refusal {
                tests: data.failure.tests.clone(),
                text: data.failure.text.clone(),
            });
        }
        let summary = job["output"]["summary"].as_str().unwrap_or_default();
        Ok(diagnostics(summary).failure)
    }

    fn diagnostics(&mut self, p: &Policy, id: u64) -> Option<Arc<Diagnostics>> {
        let key = (p.repository_id, id);
        if let Some(data) = self.logs.get(&key) {
            assert!(data.is_some() || self.incomplete);
            return data.clone();
        }
        let data = self.log(p, id).ok().map(|log| Arc::new(diagnostics(&log)));
        self.incomplete |= data.is_none();
        assert!(self.logs.insert(key, data.clone()).is_none());
        data
    }

    fn log(&self, policy: &Policy, job: u64) -> Result<String> {
        assert!(job > 0);
        assert!(self.token.starts_with("ghu_"));
        let link = self
            .api
            .0
            .get(endpoint(policy, &format!("actions/jobs/{job}/logs"))?)
            .header("Authorization", format!("Bearer {}", self.token))
            .call()?;
        let link = link.headers().get("location").context("missing job log")?;
        let link = link.to_str()?;
        ensure!(link.starts_with("https://"), "invalid job log address");
        let mut log = self.api.0.get(link).call()?;
        ensure!(log.status().is_success(), "unexpected job log answer");
        let body = log.body_mut().with_config();
        Ok(body
            .limit(super::wire::RESPONSE_BYTES_MAX)
            .read_to_string()?)
    }

    fn clear_snapshot(&mut self) {
        self.snapshot.clear();
        self.logs.clear();
    }

    fn dispatch(&mut self, url: String) -> Result<(), ureq::Error> {
        self.clear_snapshot();
        let auth = format!("Bearer {}", self.token);
        let request = self.api.0.post(url).header("Authorization", auth);
        request.send_empty().map(drop)
    }

    fn post(&self, policy: &Policy, path: &str, body: Value) -> Result<Value> {
        assert!(self.token.starts_with("ghu_"));
        assert!(matches!(path, "git/trees" | "git/commits" | "git/refs"));
        assert!(body.is_object());
        read(
            self.api
                .0
                .post(endpoint(policy, path)?)
                .header("Authorization", format!("Bearer {}", self.token))
                .send_json(body),
        )
    }
}

impl Remote for Github {
    fn unchanged(&mut self, p: &Policy, parked: Option<Parked<'_>>) -> Result<bool> {
        let watching = parked.is_some_and(|key| key.id == 0);
        if !watching || self.watching {
            self.clear_snapshot();
            self.incomplete = false;
        }
        self.watching = watching;
        let Some(parked) = parked else {
            return Ok(false);
        };
        assert!(!parked.head.is_empty());
        let prior = self.parked[parked.id as usize % PARKED_MAX].load(Ordering::Relaxed);
        assert!(parked.id == 0 || self.snapshot.is_empty());
        Ok(prior != 0
            && (parked.id == 0 || self.default_head(p)? == parked.base)
            && prior == self.stamp(p, parked)?)
    }

    fn remember(&mut self, p: &Policy, parked: Parked<'_>) -> Result<()> {
        assert!(!parked.head.is_empty());
        assert_eq!(parked.head == parked.base, parked.id == 0);
        let stamp = if self.incomplete {
            0
        } else {
            self.stamp(p, parked)?
        };
        self.parked[parked.id as usize % PARKED_MAX].store(stamp, Ordering::Relaxed);
        Ok(())
    }

    fn current(&mut self, p: &Policy) -> Result<String> {
        let repo = self.get(p, "")?;
        ensure!(
            repo["id"] == p.repository_id && repo["full_name"] == p.repository,
            "repository binding changed"
        );
        ensure!(
            repo["default_branch"] == p.branch,
            symbiote_engine::Unavailable("The default branch changed. Check the branch name.")
        );
        assert!(p.repository_id > 0);
        assert!(!p.branch.contains('/'));
        self.default_head(p)
    }

    fn stage(&mut self, p: &Policy, bundle: &Bundle, parent: &str) -> Result<String> {
        revision(&bundle.tree)?;
        revision(&bundle.base_tree)?;
        revision(parent)?;
        let changes: Vec<_> = bundle
            .files
            .iter()
            .map(|f| json!({"path":f.path,"mode":f.mode,"type":"blob","content":f.contents}))
            .collect();
        assert_eq!(changes.len(), bundle.files.len());
        assert!(changes.iter().all(|change| change["type"] == "blob"));
        assert!(
            changes
                .iter()
                .zip(&bundle.files)
                .all(|(item, file)| item["path"] == file.path)
        );
        let tree = self.post(
            p,
            "git/trees",
            json!({"base_tree":bundle.base_tree,"tree":changes}),
        )?;
        ensure!(
            tree["sha"] == bundle.tree,
            "remote tree differs from verified tree"
        );
        let actor = json!({"name":"Symbiote","email":"symbiote@localhost"});
        let body = json!({
            "message":format!("Verified repair {}",bundle.ticket.id),
            "tree":bundle.tree, "parents":[parent],
            "author":actor, "committer":actor
        });
        assert_eq!(body["author"], body["committer"]);
        assert_eq!(body["tree"], tree["sha"]);
        assert_eq!(body["parents"], json!([parent]));
        let commit = self.post(p, "git/commits", body)?;
        matches_commit(&commit, &bundle.tree, parent)?;
        Ok(revision(field(&commit, "sha")?)?.into())
    }

    fn verify(&mut self, p: &Policy, head: &str, tree: &str, base: &str) -> Result<()> {
        assert_ne!(head, base);
        revision(head)?;
        let commit = self.get(p, &format!("git/commits/{head}"))?;
        ensure!(commit["sha"] == head, "unexpected candidate revision");
        matches_commit(&commit, tree, base)
    }

    fn contains(&mut self, p: &Policy, head: &str, tip: &str) -> Result<bool> {
        revision(head)?;
        revision(tip)?;
        let result = self.get(p, &format!("compare/{head}...{tip}?per_page=1"))?;
        ensure!(
            result["base_commit"]["sha"] == head,
            "unexpected comparison base"
        );
        match field(&result, "status")? {
            "ahead" | "identical" if result["merge_base_commit"]["sha"] == head => Ok(true),
            "behind" | "diverged" => Ok(false),
            _ => anyhow::bail!("uncertain commit ancestry"),
        }
    }

    fn publish(&mut self, p: &Policy, branch: &str, head: &str) -> Result<()> {
        p.validate()?;
        revision(head)?;
        let name = candidate_ref(p, branch)?;
        let body = json!({"ref":name,"sha":head});
        assert_ne!(body["ref"], format!("refs/heads/{}", p.branch));
        assert_eq!(body["sha"], head);
        assert!(body.get("force").is_none());
        self.clear_snapshot();
        let reply = self.post(p, "git/refs", body)?;
        ensure!(
            reply["ref"] == name && reply["object"]["sha"] == head,
            "unconfirmed candidate branch"
        );
        Ok(())
    }

    fn branch(&mut self, p: &Policy, branch: &str) -> Result<Option<String>> {
        p.validate()?;
        let name = candidate_ref(p, branch)?;
        assert!(name.ends_with(branch));
        let request = self
            .api
            .0
            .get(endpoint(p, &format!("git/ref/heads/{branch}"))?)
            .header("Authorization", format!("Bearer {}", self.token))
            .call();
        if matches!(request, Err(ureq::Error::StatusCode(404))) {
            return Ok(None);
        }
        let reply: Value = read(request)?;
        ensure!(reply["ref"] == name, "unexpected candidate ref");
        Ok(Some(revision(field(&reply["object"], "sha")?)?.into()))
    }

    fn checks(&mut self, p: &Policy, branch: &str, head: &str) -> Result<Gate> {
        revision(head)?;
        let required = p.required(branch);
        if required.is_empty() {
            p.validate()?;
            return Ok(Gate::Passed);
        }
        let suites = self.suites(p, head)?;
        let all = page(&suites, "check_suites")?;
        assert!(!required.is_empty());
        assert!(required.len() <= PAGE_MAX);
        assert!(p.app_id > 0);
        let mut complete = false;
        for suite in all.iter().filter(|s| s["head_branch"] == branch) {
            let mut passed = BTreeSet::new();
            ensure!(
                suite["head_sha"] == head && suite["app"]["id"] == p.app_id,
                "unexpected check suite"
            );
            match suite_gate(suite, branch == p.branch) {
                Gate::Missing => continue,
                Gate::Passed => {}
                gate => return Ok(gate),
            }
            let data = self.jobs(p, head, suite)?;
            let jobs = page(&data, "check_runs")?;
            for job in jobs {
                if job["status"] != "completed" {
                    return Ok(Gate::Running);
                }
                let name = field(job, "name")?;
                if job["conclusion"] == "success" {
                    passed.insert(name.to_owned());
                } else if job["conclusion"] != "skipped" || required.iter().any(|n| n == name) {
                    return Ok(Gate::Failed);
                }
            }
            assert!(passed.len() <= jobs.len());
            assert!(passed.len() <= PAGE_MAX);
            complete |= required.iter().all(|n| passed.contains(n));
        }
        assert!(!complete || !all.is_empty());
        Ok(if complete {
            Gate::Passed
        } else {
            Gate::Missing
        })
    }

    fn merge(&mut self, p: &Policy, head: &str) -> Result<Merge> {
        revision(head)?;
        self.clear_snapshot();
        let url = endpoint(p, &format!("git/refs/heads/{}", p.branch))?;
        let body = json!({"sha":head,"force":false});
        assert!(url.ends_with(&format!("/refs/heads/{}", p.branch)));
        assert_eq!(body["force"], false);
        assert_eq!(body["sha"], head);
        let result = self
            .api
            .0
            .patch(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body);
        if matches!(
            result,
            Err(ureq::Error::StatusCode(401 | 403 | 404 | 409 | 422))
        ) {
            return Ok(Merge::Refused);
        }
        let reply: Value = read(result)?;
        ensure!(
            reply["ref"] == format!("refs/heads/{}", p.branch) && reply["object"]["sha"] == head,
            "unconfirmed fast-forward"
        );
        Ok(Merge::Confirmed)
    }

    fn rerun(&mut self, p: &Policy, tip: &str, history: &[&str]) -> Result<Option<Checks>> {
        let (&head, earlier) = history.split_first().context("missing main revision")?;
        assert!(!earlier.contains(&head));
        let mut failed = BTreeMap::new();
        let data = self.runs(p, &p.branch, head)?;
        let runs = page(&data, "workflow_runs")?;
        for (index, run) in runs.iter().enumerate() {
            let same = |other: &Value| other["workflow_id"] == run["workflow_id"];
            if runs[..index].iter().any(same) {
                continue;
            }
            if run["status"] != "completed" {
                if head == tip {
                    return Ok(None);
                }
                continue;
            }
            if matches!(run["conclusion"].as_str(), Some("success" | "skipped")) {
                continue;
            }
            let attempts = run["run_attempt"].as_u64().filter(|&n| n > 0);
            let attempts = attempts.context("missing attempt")?;
            let id = run["id"].as_u64().context("missing run id")?;
            let older = runs[index + 1..].iter().any(same);
            let has_prior = attempts > 1 || !earlier.is_empty() || older;
            if run["conclusion"] == "failure" && has_prior {
                match self.failures(p, &runs[index..], earlier) {
                    Ok((current, prior)) => {
                        let confirmed = current > 0 && current == prior.len();
                        let workflow = run["workflow_id"].as_u64().context("missing workflow")?;
                        for (name, job) in prior {
                            let key = format!("{workflow} / {name}");
                            assert!(failed.insert(key, job).is_none());
                        }
                        if confirmed {
                            continue;
                        }
                    }
                    Err(error) => {
                        self.incomplete = true;
                        eprintln!("Could not confirm repeated job failures: {error:#}");
                    }
                }
            }
            if head != tip || !may_rerun(attempts) {
                continue;
            }
            let is_cancelled = run["conclusion"] == "cancelled";
            let what = ["rerun-failed-jobs", "rerun"][usize::from(is_cancelled)];
            let url = endpoint(p, &format!("actions/runs/{id}/{what}"))?;
            if let Err(error) = self.dispatch(url) {
                self.incomplete = true;
                eprintln!("Could not rerun failed GitHub jobs: {error}");
                continue;
            }
            return Ok(None);
        }
        self.confirmed(p, head, runs, failed)
    }

    fn results(
        &mut self,
        p: &Policy,
        branch: &str,
        head: &str,
        other: Option<&Checks>,
    ) -> Result<Checks> {
        let data = self.runs(p, branch, head)?;
        let runs = page(&data, "workflow_runs")?;
        let results = self.read_results(p, branch, head, other, runs, true)?;
        self.incomplete |= other.map_or_else(
            || results.failed.is_empty(),
            |now| {
                now.failed
                    .keys()
                    .any(|key| !results.passed.contains(key) && !results.failed.contains_key(key))
            },
        );
        Ok(results)
    }

    fn main_results(&mut self, p: &Policy, head: &str) -> Result<Checks> {
        let data = self.runs(p, &p.branch, head)?;
        let runs = page(&data, "workflow_runs")?;
        let names = Checks::default();
        let checks = self.read_results(p, &p.branch, head, Some(&names), runs, false)?;
        assert!(checks.failed.values().all(|why| why.text.is_empty()));
        assert!(checks.failed.values().all(|why| why.tests.is_empty()));
        Ok(checks)
    }

    fn cancel(&mut self, p: &Policy, branch: &str, head: &str) -> Result<()> {
        candidate_ref(p, branch)?;
        revision(head)?;
        assert_ne!(branch, p.branch);
        let data = self.workflow_list(p, branch, head)?;
        for run in page(&data, "workflow_runs")? {
            if run["head_sha"] != head
                || run["head_branch"] != branch
                || run["status"] == "completed"
            {
                continue;
            }
            let id = run["id"].as_u64().context("missing run id")?;
            assert!(id > 0);
            let url = endpoint(p, &format!("actions/runs/{id}/cancel"))?;
            let result = self.dispatch(url);
            if !matches!(result, Err(ureq::Error::StatusCode(409))) {
                result?;
            }
        }
        Ok(())
    }

    fn delete_branch(&mut self, p: &Policy, branch: &str) -> Result<()> {
        p.validate()?;
        let name = candidate_ref(p, branch)?;
        self.clear_snapshot();
        let url = endpoint(p, &format!("git/{name}"))?;
        assert!(url.ends_with(&format!("/refs/heads/{branch}")));
        assert!(!url.ends_with(&format!("/refs/heads/{}", p.branch)));
        let result = self
            .api
            .0
            .delete(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .call();
        if matches!(result, Err(ureq::Error::StatusCode(404 | 422))) {
            return Ok(());
        }
        let response = result.map_err(lost)?;
        ensure!(
            response.status().is_success() || matches!(response.status().as_u16(), 404 | 422),
            "unexpected GitHub delete response"
        );
        Ok(())
    }
}
