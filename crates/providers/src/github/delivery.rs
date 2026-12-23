use super::{
    Access,
    wire::{Api, read},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::accept::{Gate, Merge};
use symbiote_engine::acceptance::{Bundle, Policy, Remote};

const SUITES_MAX: usize = 8;
const FAILED_JOBS_MAX: usize = 3;
const SYMPTOMS_MAX: usize = 24;
const SYMPTOM_CHARS_MAX: usize = 200;
const FAILURE_HEADS: [&str; 4] = ["not ok", "--- FAIL", "FAILED ", "thread '"];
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
const ATTEMPTS_MAX: u64 = 2;
const ETAG_BYTES_MAX: usize = 256;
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

fn failed(list: &Value) -> impl Iterator<Item = &Value> {
    let failed = |item: &&Value| item["conclusion"] == "failure";
    list.as_array().into_iter().flatten().filter(failed)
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

pub fn symptoms(log: &str) -> Vec<String> {
    assert!(log.len() as u64 <= super::wire::RESPONSE_BYTES_MAX);
    let lines: Vec<String> = log.lines().map(plain).filter(|l| !l.is_empty()).collect();
    let ends = |line: &String| BLOCK_ENDS.iter().any(|end| line.starts_with(end));
    let heads = |line: &str| {
        let number = line.split_once(") ").map_or("", |(number, _)| number);
        FAILURE_HEADS.iter().any(|head| line.starts_with(head))
            || !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
    };
    let mut told: Vec<&String> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let block = if line.starts_with("(fail)") {
            let start = lines[..at].iter().rposition(ends).map_or(0, |end| end + 1);
            &lines[start.max(at.saturating_sub(SYMPTOMS_MAX))..at]
        } else if heads(line) {
            let rest = &lines[at + 1..];
            &rest[..rest.iter().position(ends).unwrap_or(rest.len())]
        } else {
            continue;
        };
        if !told.contains(&line) {
            told.push(line);
            told.extend(block);
        }
    }
    if told.is_empty() {
        let errors = lines.iter().filter(|l| l.to_lowercase().contains("error"));
        told = errors.rev().take(SYMPTOMS_MAX / 2).collect();
        told.reverse();
    }
    told.truncate(SYMPTOMS_MAX);
    assert!(told.len() <= lines.len());
    told.into_iter().cloned().collect()
}

fn page<'a>(v: &'a Value, name: &str) -> Result<&'a [Value]> {
    assert!(matches!(name, "check_runs" | "check_suites"));
    let list = v[name].as_array().context("missing GitHub check list")?;
    ensure!(
        list.len() <= PAGE_MAX && v["total_count"] == list.len(),
        "incomplete GitHub checks"
    );
    Ok(list)
}

impl Github {
    pub fn open() -> Result<Self> {
        Access::default().open()
    }

    pub fn branch_changed(
        &self,
        policy: &Policy,
        etag: &mut Option<String>,
    ) -> Result<Option<String>> {
        assert!(self.token.starts_with("ghu_"));
        let mut req = self
            .api
            .0
            .get(endpoint(policy, &format!("branches/{}", policy.branch))?)
            .header("Authorization", format!("Bearer {}", self.token));
        if let Some(tag) = etag.as_deref()
            && !tag.is_empty()
            && tag.len() <= ETAG_BYTES_MAX
            && !tag.chars().any(char::is_control)
        {
            req = req.header("If-None-Match", tag);
        }
        let response = req.call();
        if matches!(response, Err(ureq::Error::StatusCode(304))) {
            return Ok(None);
        }
        let mut response = response.map_err(|error| match error {
            ureq::Error::StatusCode(401) => anyhow::anyhow!("GitHub authorization revoked"),
            ureq::Error::StatusCode(code) => anyhow::anyhow!("GitHub HTTP {code}"),
            _ => anyhow::anyhow!("GitHub transport failed"),
        })?;
        if response.status().as_u16() == 304 {
            return Ok(None);
        }
        ensure!(response.status().is_success(), "unexpected GitHub response");
        let tag = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .filter(|s| {
                !s.is_empty() && s.len() <= ETAG_BYTES_MAX && !s.chars().any(char::is_control)
            })
            .map(str::to_owned);
        let branch: Value = response
            .body_mut()
            .with_config()
            .limit(super::wire::RESPONSE_BYTES_MAX)
            .read_json()
            .map_err(|_| anyhow::anyhow!("malformed or oversized GitHub response"))?;
        ensure!(branch["name"] == policy.branch, "unexpected branch");
        let head = revision(field(&branch["commit"], "sha")?)?;
        *etag = tag;
        assert!(
            etag.as_ref()
                .is_none_or(|value| value.len() <= ETAG_BYTES_MAX)
        );
        Ok(Some(head.into()))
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

    fn log(&self, policy: &Policy, job: u64) -> Result<String> {
        assert!(job > 0);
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
        assert!(log.status().is_success());
        let body = log.body_mut().with_config();
        Ok(body
            .limit(super::wire::RESPONSE_BYTES_MAX)
            .read_to_string()?)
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
    fn current(&mut self, p: &Policy) -> Result<String> {
        let repo = self.get(p, "")?;
        ensure!(
            repo["id"] == p.repository_id
                && repo["full_name"] == p.repository
                && repo["default_branch"] == p.branch,
            "repository binding changed"
        );
        assert!(p.repository_id > 0);
        assert!(!p.branch.contains('/'));
        let branch = self.get(p, &format!("branches/{}", p.branch))?;
        ensure!(
            branch["protected"] == true && branch["name"] == p.branch,
            "expected protected default branch"
        );
        Ok(revision(field(&branch["commit"], "sha")?)?.into())
    }

    fn stage(&mut self, p: &Policy, bundle: &Bundle) -> Result<String> {
        revision(&bundle.tree)?;
        revision(&bundle.base_tree)?;
        revision(&bundle.ticket.base.head)?;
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
        let actor = json!({"name":"Symbiote","email":"symbiote@localhost","date":bundle.date});
        let body = json!({
            "message":format!("Verified repair {}",bundle.ticket.id),
            "tree":bundle.tree, "parents":[bundle.ticket.base.head],
            "author":actor, "committer":actor
        });
        assert_eq!(body["author"], body["committer"]);
        assert_eq!(body["tree"], tree["sha"]);
        assert_eq!(body["parents"], json!([bundle.ticket.base.head]));
        let commit = self.post(p, "git/commits", body)?;
        matches_commit(&commit, &bundle.tree, &bundle.ticket.base.head)?;
        Ok(revision(field(&commit, "sha")?)?.into())
    }

    fn verify(&mut self, p: &Policy, head: &str, tree: &str, base: &str) -> Result<()> {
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
        let data = self.get(
            p,
            &format!(
                "commits/{head}/check-suites?app_id={}&per_page={PAGE_MAX}",
                p.app_id
            ),
        )?;
        let all = page(&data, "check_suites")?;
        ensure!(all.len() <= SUITES_MAX, "too many check suites");
        let required = p.required(branch);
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
            if suite["status"] != "completed" {
                return Ok(Gate::Running);
            }
            if suite["conclusion"] != "success" {
                return Ok(Gate::Failed);
            }
            let id = suite["id"].as_u64().context("missing suite id")?;
            let data = self.get(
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

    fn rerun(&mut self, p: &Policy, branch: &str, head: &str) -> Result<bool> {
        revision(head)?;
        assert!(branch == p.branch || candidate_ref(p, branch).is_ok());
        let query = format!("actions/runs?head_sha={head}&branch={branch}&per_page={SUITES_MAX}");
        let data = self.get(p, &query)?;
        let runs = data["workflow_runs"].as_array().context("missing runs")?;
        assert!(runs.len() <= PAGE_MAX);
        for run in runs {
            ensure!(run["head_sha"] == head, "unexpected workflow run");
            if run["status"] != "completed" {
                return Ok(true);
            }
            if matches!(run["conclusion"].as_str(), Some("success" | "skipped")) {
                continue;
            }
            if run["run_attempt"]
                .as_u64()
                .is_none_or(|n| n >= ATTEMPTS_MAX)
            {
                return Ok(false);
            }
            let id = run["id"].as_u64().context("missing run id")?;
            let url = endpoint(p, &format!("actions/runs/{id}/rerun-failed-jobs"))?;
            let sent = self
                .api
                .0
                .post(url)
                .header("Authorization", format!("Bearer {}", self.token))
                .send_empty();
            if let Err(error) = sent {
                eprintln!("Could not rerun failed GitHub jobs: {error}");
                return Ok(false);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn failure(&mut self, p: &Policy, branch: &str, head: &str) -> Result<Option<String>> {
        revision(head)?;
        candidate_ref(p, branch)?;
        let query = format!("actions/runs?head_sha={head}&branch={branch}&per_page={SUITES_MAX}");
        let mut found = Vec::new();
        for run in failed(&self.get(p, &query)?["workflow_runs"]) {
            let id = run["id"].as_u64().context("missing run id")?;
            let jobs = format!("actions/runs/{id}/jobs?filter=latest&per_page={PAGE_MAX}");
            for job in failed(&self.get(p, &jobs)?["jobs"]).take(FAILED_JOBS_MAX) {
                let log = self.log(p, job["id"].as_u64().context("missing job id")?)?;
                found.push(format!(
                    "{}:\n{}",
                    field(job, "name")?,
                    symptoms(&log).join("\n")
                ));
            }
        }
        Ok((!found.is_empty()).then(|| found.join("\n\n")))
    }

    fn delete_branch(&mut self, p: &Policy, branch: &str) -> Result<()> {
        p.validate()?;
        let name = candidate_ref(p, branch)?;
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
        let response = result.map_err(|error| match error {
            ureq::Error::StatusCode(code) => anyhow::anyhow!("GitHub HTTP {code}"),
            _ => anyhow::anyhow!("GitHub transport failed"),
        })?;
        ensure!(
            response.status().is_success() || matches!(response.status().as_u16(), 404 | 422),
            "unexpected GitHub delete response"
        );
        Ok(())
    }
}
