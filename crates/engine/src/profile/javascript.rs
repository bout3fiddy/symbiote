use super::factory::Updating;
use super::verdict::LINE_CHARS_MAX;
use super::*;

const DETAILS_MAX: usize = 2;
const DETAILS: [&str; 6] = [
    "Expected:",
    "Received:",
    "expected:",
    "actual:",
    "- Expected",
    "+ Received",
];

const BUN_UPDATING: Updating = Updating {
    lockfile: "bun.lock",
    resolve: |registry| {
        let mut args = argv("bun install --lockfile-only --ignore-scripts");
        args.push(format!("--registry={registry}"));
        args
    },
    install: |registry| {
        let mut args = argv("bun install --frozen-lockfile --ignore-scripts");
        args.push(format!("--registry={registry}"));
        args
    },
    installed: |name, version| {
        let (name, version) = (serde_json::json!(name), serde_json::json!(version));
        let script = format!(
            "const fs=require('fs');const at='node_modules/'+{name}+'/package.json';\
             const is=fs.existsSync(at)&&JSON.parse(fs.readFileSync(at));\
             if(!is||is.name!=={name}||is.version!=={version}){{\
             console.log('not installed: '+{name});process.exit(1)}}"
        );
        vec!["bun".into(), "-e".into(), script]
    },
};

pub(super) const BUN: Profile = Profile {
    runtime: Runtime::Bun,
    name: "bun",
    manifests: &["bun.lock", "bun.lockb", "bunfig.toml", "package.json"],
    manifest_required: false,
    extensions: &["ts", "tsx", "js", "jsx", "mjs", "mts", "cjs", "cts"],
    ignored: &[],
    test: is_test,
    test_command: Some(test_command),
    probe_format: include_str!("bun.txt"),
    matches_probe: |probe| probe.contains("bun:test") && probe.contains("expect("),
    passed: |probe| {
        probe.bun_ran()
            && probe.bun_count("pass").is_some_and(|n| n > 0)
            && probe.exact("0 fail")
            && !probe.output.contains("(fail) ")
            && !probe.output.contains("error: expect(")
    },
    assertion_exit: 1,
    failure: Probe::bun_failure,
    prepare,
    updating: Some(&BUN_UPDATING),
};

pub(super) const NODE: Profile = Profile {
    runtime: Runtime::Node,
    name: "node",
    manifests: &[
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "pnpm-lock.yaml",
        "yarn.lock",
    ],
    manifest_required: false,
    extensions: &["ts", "js", "mjs", "mts", "cjs", "cts"],
    ignored: &[],
    test: is_test,
    test_command: Some(test_command),
    probe_format: include_str!("node.txt"),
    matches_probe: |probe| {
        probe.contains("node:test")
            && probe.contains("strictEqual")
            && probe.contains("symbiote_probe")
    },
    passed: |probe| {
        probe.exact("ok 1 - symbiote_probe") && probe.exact("# tests 1") && probe.exact("# pass 1")
    },
    assertion_exit: 1,
    failure: |probe| {
        if !probe.exact("not ok 1 - symbiote_probe")
            || !probe.exact("# tests 1")
            || !probe.exact("# fail 1")
            || !probe.exact("code: 'ERR_ASSERTION'")
        {
            return None;
        }
        Some(
            probe
                .output
                .split_once("\n  error:")?
                .1
                .split_once("\n  stack:")?
                .0
                .trim()
                .into(),
        )
    },
    prepare,
    updating: None,
};

fn is_test(name: &str, path: &str) -> bool {
    name.contains(".test.")
        || name.contains(".spec.")
        || path.split('/').any(|part| part == "tests")
}

fn test_command(recipe: &Recipe, path: &str, title: Option<&str>) -> Vec<String> {
    let mut args = if recipe.runtime == Runtime::Bun {
        argv("bun test")
    } else if title.is_some() {
        argv("node --test --test-reporter=tap")
    } else {
        argv("node --test")
    };
    args.push(format!("./{path}"));
    assert_eq!(args[0], recipe.runtime.name());
    assert!(
        args.last()
            .is_some_and(|s| s.strip_prefix("./") == Some(path))
    );
    args
}

pub(super) fn node_suffix(ext: &str) -> &'static str {
    if matches!(ext, "ts" | "mts" | "cts") {
        "mts"
    } else {
        "mjs"
    }
}

fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    assert!(matches!(recipe.runtime, Runtime::Bun | Runtime::Node));
    recipe.javascript(project.package, project.paths);
    let ext = if recipe.runtime == Runtime::Bun {
        "ts"
    } else {
        node_suffix(project.ext)
    };
    recipe.probe_path = format!("{}_symbiote.test.{ext}", project.stem);
    assert!(recipe.runtime.is_test(&recipe.probe_path));
    Ok(test_command(
        recipe,
        &recipe.probe_path,
        Some("symbiote_probe"),
    ))
}

impl Recipe {
    fn javascript(&mut self, package: &serde_json::Value, paths: &[&str]) {
        let has = |name| paths.contains(&name);
        let scripts = &package["scripts"];
        let manager = if self.runtime == Runtime::Bun {
            if has("bun.lock") || has("bun.lockb") {
                self.setup.push(argv("bun install --frozen-lockfile"));
            }
            "bun"
        } else if has("pnpm-lock.yaml") {
            self.setup
                .push(argv("corepack pnpm install --frozen-lockfile"));
            "corepack pnpm"
        } else if has("yarn.lock") {
            self.setup
                .push(argv("corepack yarn install --frozen-lockfile"));
            "corepack yarn"
        } else {
            if has("package-lock.json") || has("npm-shrinkwrap.json") {
                self.setup.push(argv("npm ci --no-audit --no-fund"));
            }
            "npm"
        };
        if self.setup.is_empty()
            && ["dependencies", "devDependencies", "optionalDependencies"]
                .iter()
                .any(|k| package[k].as_object().is_some_and(|o| !o.is_empty()))
        {
            self.setup.push(argv(&format!("{manager} install")));
        }
        if scripts["typecheck"].is_string() {
            let typecheck = argv(&format!("{manager} run typecheck"));
            self.checks.push(typecheck.clone());
            self.probe_checks.push(typecheck);
        }
        if scripts["test"].is_string() {
            self.checks.push(argv(&format!("{manager} run test")));
        } else if self.runtime == Runtime::Bun {
            self.checks.push(argv("bun test"));
        } else {
            self.checks.push(argv("node --test"));
        }
        assert!(self.setup.len() <= 1);
        assert_eq!(
            self.checks.len(),
            1 + usize::from(scripts["typecheck"].is_string())
        );
    }
}

impl Probe {
    fn bun_count(&self, label: &str) -> Option<usize> {
        assert!(matches!(
            label,
            "expect() calls" | "expect() call" | "fail" | "pass"
        ));
        let mut counts = self.output.lines().filter_map(|line| {
            let (n, kind) = line.trim().split_once(' ')?;
            (kind == label).then(|| n.parse().ok()).flatten()
        });
        let count = counts.next()?;
        let is_stray = ["Unhandled error", "Unhandled rejection"]
            .iter()
            .any(|words| self.output.contains(words));
        (counts.next().is_none() && !is_stray).then_some(count)
    }

    fn bun_ran(&self) -> bool {
        self.bun_count("expect() calls")
            .or_else(|| self.bun_count("expect() call"))
            .is_some_and(|n| n > 0)
    }

    pub(super) fn bun_refusal(&self) -> &'static str {
        match self.bun_count("fail") {
            Some(0) => "no test fails",
            Some(1) => {
                "the test that fails threw an error of another kind. Catch it and compare it \
                with expect(...), without a message of its own, or mend the setup"
            }
            Some(_) => "several tests fail. Keep the one that shows it, mend or drop the others",
            None => {
                "the file did not load, something threw outside a test, or what failed is no \
                assertion"
            }
        }
    }

    fn bun_failure(&self) -> Option<String> {
        if self.bun_count("fail") != Some(1) {
            return None;
        }
        let mut assertion: Option<String> = None;
        let mut details = 0;
        for line in self.output.lines() {
            let detail = line.trim();
            let (kind, _) = line.split_once(": ").unwrap_or_default();
            if kind == "error" || kind.ends_with("Error") && !kind.contains(' ') {
                let reason = line.strip_prefix("error: ").unwrap_or(line);
                let is_assertion = kind == "AssertionError" || reason.starts_with("expect(");
                assertion = is_assertion.then(|| reason.chars().take(LINE_CHARS_MAX).collect());
                details = 0;
            } else if let Some(name) = line.strip_prefix("(fail) ") {
                let name = name
                    .rsplit_once(" [")
                    .filter(|(_, ms)| ms.ends_with("ms]"))
                    .map_or(name, |v| v.0);
                let assertion = assertion.filter(|_| !name.is_empty())?;
                return Some(format!("{name}: {assertion}"));
            } else if let Some(current) = &mut assertion
                && details < DETAILS_MAX
                && DETAILS.iter().any(|start| detail.starts_with(start))
            {
                let piece: String = detail.chars().take(160).collect();
                if current.len() + piece.len() + 3 <= 512 {
                    current.push_str(" | ");
                    current.push_str(&piece);
                }
                details += 1;
                assert!(details <= DETAILS_MAX);
            }
        }
        None
    }
}
