use super::*;

pub(super) fn script(case: Sample) -> Result<Team<Script, Disposable>> {
    Ok(Team {
        model: Script::new(case),
        sandbox: Disposable::new(case)?,
    })
}

pub(super) struct Script {
    case: Sample,
    pub(super) calls: usize,
    hunted: bool,
    pub(super) first: String,
    prefix_system: String,
    prefix_user: [String; 2],
}

impl Model for Script {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| self.answer(request))
    }
}

impl Script {
    fn answer(&mut self, request: Value) -> Result<Value> {
        let model = request["model"].as_str().context("missing model")?;
        if self.calls == 0 {
            self.hunted = true;
            self.first = model.into();
        }
        let payload = merge_payload(&request)?;
        if let Some(choices) = payload.as_array() {
            assert!(request["reasoning_effort"] == "low");
            assert!(choices.len() == 2);
            assert!(
                choices
                    .iter()
                    .all(|c| c.get("sources").is_some() && c.get("manifest").is_some()),
                "invalid selection"
            );
            return Ok(response(json!({"runtime":self.case.runtime})));
        }

        self.check_prefix(&request, &payload, model)?;
        self.check_model(model)?;
        let answer = match self.calls {
            0 => {
                let hunter = symbiote_providers::catalog::resolve(model);
                assert_eq!(
                    payload["model_discipline"],
                    hunter.context("unknown hunter")?.discipline()
                );
                json!({
                    "finding":{
                        "title": "clampToMaximum returns the larger input",
                        "kind": "security",
                        "severity": "high",
                        "claim": "exceeds upper bound",
                        "evidence": "range line 1",
                        "probe": self.case.probe
                    },
                    "covered": "checked clamp bounds"
                })
            }
            1 | 3 | 4 => json!({"approve":true}),
            2 if payload["companions"][0]["path"] == "limit.py" => edits(&[
                [self.case.path, self.case.before, self.case.after],
                ["limit.py", "max(", "min("],
            ]),
            2 => self.case.fix(),
            _ => bail!("duplicate call"),
        };
        let usage = if model == self.first {
            json!({
                "prompt_tokens": 12,
                "prompt_tokens_details":{
                    "cached_tokens": 4
                },
                "completion_tokens": 9,
                "cost_usd": 0.001
            })
        } else {
            json!({"input_tokens":12,"input_tokens_details":{"cached_tokens":4},"output_tokens":9})
        };
        self.calls += 1;
        Ok(metered_response(answer, usage))
    }
}

impl Script {
    pub(super) fn new(case: Sample) -> Self {
        Self {
            case,
            calls: 0,
            hunted: false,
            first: String::new(),
            prefix_system: String::new(),
            prefix_user: Default::default(),
        }
    }

    fn check_prefix(&mut self, request: &Value, payload: &Value, model: &str) -> Result<()> {
        assert_eq!(request["reasoning_effort"], "high", "{model} held back");
        assert_eq!(request["max_tokens"], 131_072, "{model} cut short");
        let sys = request["messages"][0]["content"]
            .as_str()
            .context("missing system")?;
        let usr = request["messages"][1]["content"]
            .as_str()
            .context("missing prefix")?;
        let is_vote = matches!(self.calls, 1 | 3 | 4);
        let tools = request["tools"].as_array().context("missing tools")?;
        assert_eq!(tools.len(), 3 - usize::from(is_vote), "wrong tools");
        for part in ["catalog", "companions"] {
            assert_eq!(
                payload[part].is_null(),
                is_vote,
                "{part} in the wrong place"
            );
        }
        let kept = &mut self.prefix_user[usize::from(is_vote)];
        if self.prefix_system.is_empty() {
            self.prefix_system = sys.to_owned();
        }
        if kept.is_empty() {
            usr.clone_into(kept);
        }
        assert!(self.prefix_system == sys);
        assert!(kept == usr, "prefix cache invalidated across stages");
        assert!(payload["runtime"] == json!(self.case.runtime));
        assert!(payload["path"] == self.case.path, "wrong discovery");

        Ok(())
    }

    fn check_model(&self, model: &str) -> Result<()> {
        if self.hunted {
            let hunter = self.first.as_str();
            let panel = [
                "glm-5.3",
                "moonshotai/kimi-k3.1-pro",
                "deepseek/deepseek-v4.1-flash-1214",
            ];
            let voter = |first: usize, seat: usize| {
                let mut order = panel.into_iter().cycle().skip(first).take(3);
                order.by_ref().filter(|id| *id != hunter).nth(seat)
            };
            match self.calls {
                0 => assert!(
                    hunter == "amazon/ergo" || panel.contains(&hunter),
                    "unexpected hunter {hunter}"
                ),
                1 => assert_eq!(voter(2, 0), Some(model), "wrong judge for {hunter}"),
                2 => assert_eq!(model, "amazon/ergo", "wrong fixer"),
                3 | 4 => assert_eq!(
                    voter(1, self.calls - 3),
                    Some(model),
                    "wrong reviewer for {hunter}"
                ),
                _ => bail!("duplicate call"),
            }
        } else {
            match self.calls {
                1 => assert_eq!(model, "deepseek/deepseek-v4.1-flash-1214", "wrong judge"),
                2 => assert_eq!(model, "amazon/ergo", "wrong fixer"),
                3 => assert_eq!(model, "moonshotai/kimi-k3.1-pro", "wrong first reviewer"),
                4 => assert_eq!(
                    model, "deepseek/deepseek-v4.1-flash-1214",
                    "wrong second reviewer"
                ),
                _ => bail!("duplicate call"),
            }
        }

        Ok(())
    }
}

pub(super) struct Disposable {
    case: Sample,
    pub(super) cache: tempfile::TempDir,
    pub(super) trips: usize,
}

impl Disposable {
    pub(super) fn new(case: Sample) -> Result<Self> {
        Ok(Self {
            case,
            cache: tempdir()?,
            trips: 0,
        })
    }
}

impl Sandbox for Disposable {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        const OUTPUT_BYTES_MAX: usize = 128 * 1024;
        const TIMEOUT_SECONDS: u64 = 180;
        self.trips += 1;
        let fresh = tempdir()?;
        assert!(!root.join(".env").exists(), "untracked input copied");
        for name in [self.case.path, self.case.manifest, RUNNER] {
            fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
            fs::copy(root.join(name), fresh.path().join(name))?;
        }
        for name in [
            "range.ts",
            "range.test.ts",
            "other.ts",
            "other.test.ts",
            "third.ts",
            "helper.ts",
            "spec/invariant.txt",
            "check_spec.py",
            "sim_runner.py",
        ] {
            if name != self.case.path && root.join(name).is_file() {
                fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
                fs::copy(root.join(name), fresh.path().join(name))?;
            }
        }

        copy_regressions(root, fresh.path())?;
        if root.join("limit.py").is_file() {
            fs::copy(root.join("limit.py"), fresh.path().join("limit.py"))?;
        }
        let mut path = self.cache.path().join("bin").into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").context("PATH missing")?);
        let rustup = std::env::var_os("RUSTUP_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                    .join(".rustup")
            });
        process::run(
            Command::new("python3")
                .arg("-I")
                .arg(RUNNER)
                .current_dir(fresh.path())
                .env_clear()
                .env("PATH", path)
                .env("HOME", self.cache.path())
                .env("SYMBIOTE_OFFLINE", "1")
                .env("GOPROXY", "off")
                .env("GOTOOLCHAIN", "local")
                .env("GOCACHE", self.cache.path().join("gocache"))
                .env("RUSTUP_HOME", rustup)
                .env("CARGO_NET_OFFLINE", "true")
                .env("GIT_CONFIG_NOSYSTEM", "1"),
            vec![],
            OUTPUT_BYTES_MAX,
            TIMEOUT_SECONDS,
        )
    }
}

fn copy_regressions(root: &Path, destination: &Path) -> Result<()> {
    const ENTRY_COUNT_MAX: usize = 25_000;
    let mut remaining = ENTRY_COUNT_MAX;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            remaining = remaining
                .checked_sub(1)
                .context("fixture exceeds entry limit")?;
            let item = entry?;
            ensure!(
                !item.file_type()?.is_symlink(),
                "unexpected fixture symlink"
            );
            let path = item.path();
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name == ".git" || name == "node_modules" || name == "target" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if name.contains("_regression_") {
                let rel = path.strip_prefix(root)?;
                if let Some(parent) = destination.join(rel).parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&path, destination.join(rel))?;
            }
        }
    }

    Ok(())
}
