use super::*;

const NEIGHBOR_CANDIDATES_MAX: usize = 8;
impl Runtime {
    pub fn supports_regression(self) -> bool {
        self != Self::Custom
    }

    pub(crate) fn package_for(self, target: &str, has: impl Fn(&str) -> bool) -> Option<String> {
        if self != Self::Rust {
            return None;
        }
        let manifest = Path::new(target)
            .ancestors()
            .skip(1)
            .map(|dir| dir.join("Cargo.toml"))
            .find_map(|path| {
                let name = path.to_str()?;
                has(name).then(|| name.to_owned())
            })?;
        let path = Path::new(&manifest);
        assert!(path.ends_with("Cargo.toml"));
        assert!(
            path.parent()
                .is_some_and(|parent| Path::new(target).starts_with(parent))
        );
        Some(manifest)
    }

    pub fn neighbor_candidates(self, path: &str) -> Vec<String> {
        let Some((stem, ext)) = path.rsplit_once('.') else {
            return vec![];
        };
        let (parent, name) = stem
            .rsplit_once('/')
            .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
        let mut out = vec![
            format!("{stem}.test.{ext}"),
            format!("{stem}.spec.{ext}"),
            format!("{stem}_test.{ext}"),
            format!("{parent}test_{name}.{ext}"),
            format!("tests/test_{name}.{ext}"),
            format!("tests/{name}.{ext}"),
        ];
        let alt = match ext {
            "tsx" => Some("ts"),
            "ts" => Some("tsx"),
            "jsx" => Some("js"),
            "js" => Some("jsx"),
            _ => None,
        };
        if let Some(other) = alt {
            out.push(format!("{stem}.test.{other}"));
            out.push(format!("{stem}.spec.{other}"));
        }
        if self == Runtime::Rust {
            out.push(format!("{parent}tests.rs"));
        }
        if self == Runtime::Zig {
            out.push(format!("{parent}test.zig"));
            out.push(format!("{parent}tests.zig"));
        }
        out.retain(|candidate| candidate != path && self.is_test(candidate));
        assert!(out.len() <= NEIGHBOR_CANDIDATES_MAX);
        assert!(out.iter().all(|c| c != path));
        assert!(out.iter().all(|c| self.is_test(c)));

        out
    }
}
pub fn probe_isolates_suite(runtime: Runtime, probe: &str) -> bool {
    !(runtime == Runtime::Bun && probe.contains("mock.module("))
}

pub(crate) fn regression_path(
    runtime: Runtime,
    target: &str,
    hash: &str,
    package: Option<&str>,
) -> Option<String> {
    if hash.len() < 12 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let short = &hash[..12];
    let (stem, ext) = target.rsplit_once('.').unwrap_or((target, ""));
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    let path = match runtime {
        Runtime::Bun => format!("{stem}_regression_{short}.test.ts"),
        Runtime::Node => {
            let suffix = javascript::node_suffix(ext);
            format!("{stem}_regression_{short}.test.{suffix}")
        }
        Runtime::Python => format!("{parent}test_{name}_regression_{short}.py"),
        Runtime::Go => format!("{stem}_regression_{short}_test.go"),
        Runtime::Rust => {
            let crate_dir = package
                .and_then(|p| Path::new(p).parent())
                .and_then(|p| p.to_str())
                .unwrap_or("");
            if crate_dir.is_empty() {
                format!("tests/symbiote_regression_{short}.rs")
            } else {
                format!("{crate_dir}/tests/symbiote_regression_{short}.rs")
            }
        }
        Runtime::Zig => format!("{stem}_regression_{short}_test.zig"),
        Runtime::Custom => return None,
    };
    assert!(path.contains(short));
    assert!(path.contains("_regression_"));
    Some(path)
}

pub(crate) fn regression_contents(runtime: Runtime, hash: &str, probe: &str) -> String {
    if runtime == Runtime::Go && hash.len() >= 12 && hash.is_ascii() {
        return probe.replace("TestSymbiote", &format!("TestSymbiote_{}", &hash[..12]));
    }
    probe.to_owned()
}

pub(crate) fn test_stem(runtime: Runtime, path: &str) -> Option<String> {
    let (base, _) = path.rsplit_once('.')?;
    match runtime {
        Runtime::Bun | Runtime::Node => base
            .strip_suffix(".test")
            .or_else(|| base.strip_suffix(".spec"))
            .map(str::to_owned),
        Runtime::Python => {
            if let Some(s) = base.strip_suffix("_test") {
                return Some(s.to_owned());
            }
            let (dir, name) = base.rsplit_once('/').map_or(("", base), |(d, n)| (d, n));
            let clean = name.strip_prefix("test_")?;
            if dir.is_empty() || dir == "tests" {
                Some(clean.to_owned())
            } else {
                Some(format!("{dir}/{clean}"))
            }
        }
        Runtime::Go | Runtime::Zig => base.strip_suffix("_test").map(str::to_owned),
        Runtime::Rust => Some(base.rsplit('/').next().unwrap_or(base).to_owned()),
        Runtime::Custom => None,
    }
}
