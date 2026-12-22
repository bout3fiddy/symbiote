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
const PAGE_MAX: usize = 100;

#[derive(Clone)]
pub struct Github {
    pub(super) api: Api,
    pub(super) token: String,
}

fn endpoint(policy: &Policy, path: &str) -> Result<String> {
    policy.validate()?;
    Ok(
        format!("https://api.github.com/repos/{}/{path}", policy.repository)
            .trim_end_matches('/')
            .to_owned(),
    )
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name].as_str().context("missing GitHub field")
}

fn matches_commit(commit: &Value, tree: &str, base: &str) -> Result<()> {
    ensure!(
        commit["tree"]["sha"] == tree
            && commit["parents"]
                .as_array()
                .is_some_and(|v| v.len() == 1 && v[0]["sha"] == base),
        "incorrect staged tree or parent"
    );
    Ok(())
}

fn page<'a>(v: &'a Value, name: &str) -> Result<&'a [Value]> {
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
        let mut req = self
            .api
            .0
            .get(endpoint(policy, &format!("branches/{}", policy.branch))?)
            .header("Authorization", format!("Bearer {}", self.token));
        if let Some(tag) = etag.as_deref()
            && !tag.is_empty()
            && tag.len() <= 256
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
        if let Some(tag) = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        {
            *etag = Some(tag.to_owned());
        }
        let branch: Value = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_json()
            .map_err(|_| anyhow::anyhow!("malformed or oversized GitHub response"))?;
        ensure!(branch["name"] == policy.branch, "unexpected branch");
        Ok(Some(field(&branch["commit"], "sha")?.into()))
    }

    fn get(&self, policy: &Policy, path: &str) -> Result<Value> {
        read(
            self.api
                .0
                .get(endpoint(policy, path)?)
                .header("Authorization", format!("Bearer {}", self.token))
                .call(),
        )
    }

    fn post(&self, policy: &Policy, path: &str, body: Value) -> Result<Value> {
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
        let branch = self.get(p, &format!("branches/{}", p.branch))?;
        ensure!(
            branch["protected"] == true && branch["name"] == p.branch,
            "expected protected default branch"
        );
        Ok(field(&branch["commit"], "sha")?.into())
    }

    fn stage(&mut self, p: &Policy, bundle: &Bundle) -> Result<String> {
        let changes: Vec<_> = bundle
            .files
            .iter()
            .map(|f| json!({"path":f.path,"mode":f.mode,"type":"blob","content":f.contents}))
            .collect();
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
        let commit = self.post(p, "git/commits", body)?;
        matches_commit(&commit, &bundle.tree, &bundle.ticket.base.head)?;
        Ok(field(&commit, "sha")?.into())
    }

    fn verify(&mut self, p: &Policy, head: &str, tree: &str, base: &str) -> Result<()> {
        let commit = self.get(p, &format!("git/commits/{head}"))?;
        ensure!(commit["sha"] == head, "unexpected candidate revision");
        matches_commit(&commit, tree, base)
    }

    fn contains(&mut self, p: &Policy, head: &str, tip: &str) -> Result<bool> {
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
        let name = format!("refs/heads/{branch}");
        let reply = self.post(p, "git/refs", json!({"ref":name,"sha":head}))?;
        ensure!(
            reply["ref"] == name && reply["object"]["sha"] == head,
            "unconfirmed candidate branch"
        );
        Ok(())
    }

    fn branch(&mut self, p: &Policy, branch: &str) -> Result<Option<String>> {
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
        ensure!(
            reply["ref"] == format!("refs/heads/{branch}"),
            "unexpected candidate ref"
        );
        Ok(Some(field(&reply["object"], "sha")?.into()))
    }

    fn checks(&mut self, p: &Policy, branch: &str, head: &str) -> Result<Gate> {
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
            complete |= required.iter().all(|n| passed.contains(n));
        }
        Ok(if complete {
            Gate::Passed
        } else {
            Gate::Missing
        })
    }

    fn merge(&mut self, p: &Policy, head: &str) -> Result<Merge> {
        let url = endpoint(p, &format!("git/refs/heads/{}", p.branch))?;
        let result = self
            .api
            .0
            .patch(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(json!({"sha":head,"force":false}));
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

    fn delete_branch(&mut self, p: &Policy, branch: &str) -> Result<()> {
        let url = endpoint(p, &format!("git/refs/heads/{branch}"))?;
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
