use super::*;
use symbiote_core::model_family;
use symbiote_providers::sandbox::Unavailable;

const FIX: &str = "Take the smaller of the two in range line 1 and ./limit.py:1-2, not in \
    ../limit.py:4, limit.py:0, limit.py:99999999999, gone.py:7, or a:b.";

pub(super) fn script(case: Sample) -> Result<Team<Script, Disposable>> {
    Ok(Team {
        model: Script::new(case),
        sandbox: Disposable::new(case)?,
    })
}

pub(super) struct Script {
    case: Sample,
    pub(super) calls: usize,
    pub(super) first: String,
    author: String,
    voter: String,
    prefix_system: String,
    prefix_user: [String; 2],
}

pub(super) const NEED: f64 = 0.01;

impl Model for Script {
    fn need(&self) -> f64 {
        NEED
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| self.answer(request))
    }
}

impl Script {
    fn answer(&mut self, request: Value) -> Result<Value> {
        let model = request["model"].as_str().context("missing model")?;
        let payload = merge_payload(&request)?;
        self.check_prefix(&request, &payload, model)?;
        let instructions = payload["instructions"].as_str().unwrap_or_default();
        let is_open = instructions.contains("still happen with this patch?");
        assert_eq!(is_open, self.calls == 4, "{model} got another question");
        if is_open && model == self.voter {
            let cached = json!({"cached_tokens":4});
            let usage = json!({"input_tokens":12,"input_tokens_details":cached,"output_tokens":9});
            let vote = pair::answer(&payload, json!({"approve":true}));
            return Ok(metered_response(vote, usage));
        }
        self.check_model(model);
        let is_told = request["messages"].to_string().contains(FIX);
        let is_writer = self.calls == 2;
        assert!(!is_told || is_writer, "a note for the writer alone");
        assert!(is_told || !is_writer || self.first.is_empty(), "lost note");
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
                        "severity": "medium",
                        "claim": "exceeds upper bound",
                        "evidence": format!("range line 1, {}:1", self.case.path),
                        "fix": FIX,
                        "probe": self.case.probe
                    },
                    "covered": "checked clamp bounds"
                })
            }
            1 => json!({"approve":true,"effort":"low"}),
            3 | 4 => json!({"approve":true}),
            2 if payload["places"][0]["path"] == "limit.py" => edits(&[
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
        Ok(metered_response(pair::answer(&payload, answer), usage))
    }
}

impl Script {
    pub(super) fn new(case: Sample) -> Self {
        Self {
            case,
            calls: 0,
            first: String::new(),
            author: String::new(),
            voter: String::new(),
            prefix_system: String::new(),
            prefix_user: Default::default(),
        }
    }

    fn check_prefix(&mut self, request: &Value, payload: &Value, model: &str) -> Result<()> {
        self.check_settings(request, model);
        let sys = request["messages"][0]["content"]
            .as_str()
            .context("missing system")?;
        let usr = request["messages"][1]["content"]
            .as_str()
            .context("missing prefix")?;
        let is_vote = matches!(self.calls, 1 | 3 | 4);
        let tools = request["tools"].as_array().context("missing tools")?;
        assert_eq!(tools.len(), 1, "wrong tools");
        let is_hunt = self.calls == 0;
        for (part, is_there) in [
            ("companions", is_hunt),
            ("places", !is_hunt),
            ("hardening_files", self.calls == 2),
        ] {
            assert_eq!(
                !payload[part].is_null(),
                is_there,
                "{part} in the wrong place"
            );
        }
        let places = payload["places"].as_array().map_or(&[][..], Vec::as_slice);
        assert!(places.len() <= usize::from(self.calls == 2), "{places:?}");
        for place in places {
            let source = place["source"].as_str().context("no excerpt")?;
            assert!(source.contains("max("), "{source}");
            let told = (&place["path"], &place["first_line"]);
            assert_eq!(told, (&json!("limit.py"), &json!(1)));
        }
        let advice = payload["guidance"].as_object().context("no guidance")?;
        assert_eq!(advice.contains_key("signal"), is_hunt);
        let project = usr.split("\"runtime\":").next().unwrap_or_default();
        let [known, voted] = &mut self.prefix_user;
        if known.is_empty() {
            sys.clone_into(&mut self.prefix_system);
            project.clone_into(known);
        }
        if self.calls == 3 && !voted.is_empty() && payload["evidence"]["proof"]["rest"].is_array() {
            let mut first: Value = serde_json::from_str(voted)?;
            let review: Value = serde_json::from_str(usr)?;
            let files = first["max_files"].as_u64().context("missing file limit")?;
            first["max_files"] = json!(2 * files);
            assert_eq!(first, review, "only the chunk file limit changes");
            usr.clone_into(voted);
        }
        if is_vote && voted.is_empty() {
            usr.clone_into(voted);
        }
        assert!(self.prefix_system == sys);
        assert!(project.len() < usr.len(), "no project first");
        assert!(known == project, "prefix cache invalidated across stages");
        assert!(!is_vote || voted == usr, "votes that share no prefix");
        assert!(payload["runtime"] == json!(self.case.runtime));
        assert!(payload["path"] == self.case.path, "another file");

        Ok(())
    }

    fn check_settings(&self, request: &Value, model: &str) {
        let level = &request["reasoning_effort"];
        if self.calls == 2 {
            let mut levels = symbiote_core::knobs::LEVELS.iter();
            assert!(
                levels.any(|known| level == &json!(known)),
                "{model}: {level}"
            );
        } else {
            assert_eq!(level, "high", "{model} held back");
        }
        assert_eq!(request["max_tokens"], 131_072, "{model} cut short");
    }

    fn check_model(&mut self, model: &str) {
        let is_free = |other: &str| model_family(model) != model_family(other);
        match self.calls {
            0 => self.first = model.into(),
            2 => self.author = model.into(),
            call => {
                let is_own = |voter: &str| {
                    let own = [&self.first, &self.author].map(|own| model_family(own));
                    own.contains(&model_family(voter))
                };
                assert!(call > 1 || !is_own(model), "{model} judged its own find");
                let is_second = call == 4;
                let is_kin = is_second && is_own(&self.voter) && is_own(model);
                assert!(!is_kin, "{model} is the second reviewer with a hand in it");
                assert!(!is_second || is_free(&self.voter), "{model} voted twice");
                self.voter = model.into();
            }
        }
    }
}

pub(super) struct Disposable {
    case: Sample,
    pub(super) cache: tempfile::TempDir,
    pub(super) trips: usize,
    pub(super) fault: Option<&'static str>,
    pub(super) reaches: Vec<symbiote_core::schedule::Reach>,
}

impl Disposable {
    pub(super) fn new(case: Sample) -> Result<Self> {
        Ok(Self {
            case,
            cache: tempdir()?,
            trips: 0,
            fault: None,
            reaches: vec![],
        })
    }
}

impl Sandbox for Disposable {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run_for(
        &mut self,
        plan: &Plan,
        root: &Path,
        reach: symbiote_core::schedule::Reach,
    ) -> Result<Vec<u8>> {
        assert!(root.is_absolute());
        assert!(!plan.base.head.is_empty());
        self.reaches.push(reach);
        self.run(plan, root)
    }

    fn run(&mut self, _: &Plan, root: &Path) -> Result<Vec<u8>> {
        const OUTPUT_BYTES_MAX: usize = 128 * 1024;
        const TIMEOUT_SECONDS: u64 = 180;
        self.trips += 1;
        if let Some(fault) = self.fault {
            return Err(Unavailable(fault).into());
        }
        let home = tempdir()?;
        let fresh = tempfile::tempdir_in(home.path())?;
        let tmp = tempdir()?;
        assert!(!root.join(".env").exists(), "untracked input copied");
        for name in [self.case.path, self.case.manifest, RUNNER] {
            fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
            fs::copy(root.join(name), fresh.path().join(name))?;
        }
        for name in [
            "range.ts",
            "other.ts",
            "third.ts",
            "helper.ts",
            "inner/deep.ts",
            "inner/clamp.py",
            "spec/invariant.txt",
            "check_spec.py",
            "sim_runner.py",
        ] {
            if name != self.case.path && root.join(name).is_file() {
                fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
                fs::copy(root.join(name), fresh.path().join(name))?;
            }
        }

        copy_tests(self.case.runtime, root, fresh.path())?;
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
                .env("HOME", home.path())
                .env("TMPDIR", tmp.path())
                .env("SYMBIOTE_TMP", tmp.path())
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

fn copy_tests(runtime: Runtime, root: &Path, destination: &Path) -> Result<()> {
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
            } else if let rel = path.strip_prefix(root)?
                && rel.to_str().is_some_and(|rel| runtime.is_test(rel))
            {
                if let Some(parent) = destination.join(rel).parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&path, destination.join(rel))?;
            }
        }
    }

    Ok(())
}

pub(super) struct Checks(pub(super) Sample);

impl Sandbox for Checks {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, root: &Path) -> Result<Vec<u8>> {
        let source = fixture_text(root.join(self.0.path))?;
        let probe = if source.contains(self.0.before) {
            json!({"code":1,"output":"AssertionError: 12 != 9"})
        } else {
            json!({"code":0,"output":"SYMBIOTE_PASS"})
        };
        let runner = fixture_text(root.join(RUNNER))?;
        let quoted = runner.lines().nth(1).context("missing configuration")?;
        let quoted = quoted
            .strip_prefix("config = json.loads(")
            .context("no config")?;
        let text: String = serde_json::from_str(quoted.strip_suffix(')').context("bad config")?)?;
        let config: Value = serde_json::from_str(&text)?;
        let suite = config["suite"] == true;
        let extra = config["extra"].as_array().context("missing extra probes")?;
        ensure!(
            extra.len() < symbiote_core::pile::LISTED_MAX,
            "too many probes"
        );
        let extra = vec![vec![&probe; symbiote_core::REPLAYS]; extra.len()];
        let check = json!({"phase":"check","index":0,"code":0,"duration_ms":1});
        let result = json!({
            "checks":true,
            "probes":[probe, probe, probe],
            "extra":extra,
            "timings":if suite { vec![check] } else { vec![] },
            "guards":[],
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}
