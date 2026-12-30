use super::*;

const NEIGHBOR_CANDIDATES_MAX: usize = 8;
impl Runtime {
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

    pub(crate) fn covers(self, test: &str) -> impl Fn(&str) -> bool {
        let stem = test_stem(self, test);
        move |source| {
            let Some((source, _)) = source.rsplit_once('.') else {
                return false;
            };
            let name = source.rsplit('/').next();
            stem.as_deref()
                .is_some_and(|stem| source == stem || name == Some(stem))
        }
    }
}

pub(crate) fn own_test(runtime: Runtime, target: &str, package: Option<&str>) -> Option<String> {
    let (stem, ext) = target.rsplit_once('.').unwrap_or((target, ""));
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    let path = match runtime {
        Runtime::Bun => format!("{stem}.test.ts"),
        Runtime::Node => format!("{stem}.test.{}", javascript::node_suffix(ext)),
        Runtime::Python => format!("{parent}test_{name}.py"),
        Runtime::Go => format!("{stem}_test.go"),
        Runtime::Rust => {
            let home = package.and_then(|manifest| manifest.strip_suffix("Cargo.toml"));
            format!("{}tests/{name}.rs", home.unwrap_or_default())
        }
        Runtime::Zig => format!("{stem}_test.zig"),
        Runtime::Custom => return None,
    };
    assert_ne!(path, target);
    assert!(runtime.is_test(&path));
    Some(path)
}

fn test_stem(runtime: Runtime, path: &str) -> Option<String> {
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
