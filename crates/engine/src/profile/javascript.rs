use super::verdict::LINE_CHARS_MAX;
use super::*;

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
    recipe.probe_path = format!("{}.symbiote.test.{ext}", project.stem);
    assert!(recipe.runtime.is_test(&recipe.probe_path));
    Ok(test_command(
        recipe,
        &recipe.probe_path,
        Some("symbiote_probe"),
    ))
}

impl Recipe {
    pub fn named_failure_checks(&self) -> Vec<usize> {
        if self.runtime != Runtime::Bun {
            return Vec::new();
        }
        let indices: Vec<_> = self
            .checks
            .iter()
            .enumerate()
            .filter(|(_, args)| {
                args.as_slice() == ["bun", "test"] || args.as_slice() == ["bun", "run", "test"]
            })
            .map(|(index, _)| index)
            .collect();
        assert!(indices.len() <= self.checks.len());
        assert!(
            indices
                .iter()
                .all(|index| self.checks[*index][0] == self.runtime.name())
        );
        indices
    }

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
            self.checks.push(argv(&format!("{manager} run typecheck")));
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
        counts.next().is_none().then_some(count)
    }

    fn bun_ran(&self) -> bool {
        self.bun_count("expect() calls")
            .or_else(|| self.bun_count("expect() call"))
            .is_some_and(|n| n > 0)
            && !self.output.contains("Unhandled error")
            && !self.output.contains("Unhandled rejection")
    }

    fn bun_failure(&self) -> Option<String> {
        let count = self.bun_count("fail")?;
        if count == 0 || !self.bun_ran() {
            return None;
        }
        let mut reasons = Vec::new();
        let mut assertion: Option<String> = None;
        let mut detail_lines = 0usize;
        let mut in_summary = false;
        for line in self.output.lines() {
            let trimmed = line.trim();
            if starts_summary(trimmed) {
                in_summary = true;
                continue;
            }
            if let Some(path) = trimmed.strip_suffix(':')
                && !path.contains(' ')
                && Runtime::Bun.is_test(path)
            {
                in_summary = false;
                continue;
            }
            if in_summary {
                continue;
            }
            if let Some(reason) = line.strip_prefix("error: expect(") {
                assertion = Some(format!(
                    "expect({}",
                    reason.chars().take(LINE_CHARS_MAX).collect::<String>()
                ));
                detail_lines = 0;
            } else if let Some(ref mut current) = assertion
                && detail_lines < 2
                && (trimmed.starts_with("Expected:")
                    || trimmed.starts_with("Received:")
                    || trimmed.starts_with("expected:")
                    || trimmed.starts_with("actual:")
                    || trimmed.starts_with("- Expected")
                    || trimmed.starts_with("+ Received"))
            {
                let piece: String = trimmed.chars().take(160).collect();
                if current.len() + piece.len() + 3 <= 512 {
                    current.push_str(" | ");
                    current.push_str(&piece);
                }
                detail_lines += 1;
            } else if let Some(name) = line.strip_prefix("(fail) ") {
                let name = name
                    .rsplit_once(" [")
                    .filter(|(_, ms)| ms.ends_with("ms]"))
                    .map_or(name, |v| v.0);
                if name.is_empty() {
                    return None;
                }
                reasons.push(format!("{name}: {}", assertion.take()?));
                detail_lines = 0;
            }
        }
        if reasons.len() != count {
            return None;
        }
        assert!(!reasons.is_empty());
        reasons.sort();
        Some(reasons.join("\n"))
    }
}

fn starts_summary(trimmed: &str) -> bool {
    if let Some((n, rest)) = trimmed.split_once(' ') {
        return !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
            && matches!(
                rest,
                "test failed:" | "tests failed:" | "test skipped:" | "tests skipped:"
            );
    }
    false
}
