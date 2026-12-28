use super::*;

pub(super) struct Project<'a> {
    pub config: &'a Config,
    pub target: &'a str,
    pub stem: &'a str,
    pub ext: &'a str,
    pub package: &'a serde_json::Value,
    pub paths: &'a [&'a str],
}

type Commands = fn(&Recipe, &str, Option<&str>) -> Vec<String>;

pub(crate) struct Updating {
    pub lockfile: &'static str,
    pub resolve: fn(&str) -> Vec<String>,
    pub install: fn(&str) -> Vec<String>,
    pub installed: fn(&str, &str) -> Vec<String>,
}

pub(crate) fn updating(lockfile: &str) -> Result<(Runtime, &'static Updating)> {
    let name = lockfile.rsplit('/').next().unwrap_or(lockfile);
    let found = Runtime::ALL.into_iter().find_map(|runtime| {
        let updating = runtime.profile().updating?;
        (updating.lockfile == name).then_some((runtime, updating))
    });
    assert!(!name.contains('/'));
    assert!(found.is_none_or(|(_, updating)| updating.lockfile == name));
    found.context("updates are not supported for this lockfile")
}

pub(super) struct Profile {
    pub runtime: Runtime,
    pub name: &'static str,
    pub manifests: &'static [&'static str],
    pub manifest_required: bool,
    pub extensions: &'static [&'static str],
    pub ignored: &'static [&'static str],
    pub test: fn(&str, &str) -> bool,
    pub test_command: Option<Commands>,
    pub prepare: fn(&mut Recipe, &Project<'_>) -> Result<Vec<String>>,
    pub probe_format: &'static str,
    pub assertion_exit: i32,
    pub passed: fn(&Probe) -> bool,
    pub failure: fn(&Probe) -> Option<String>,
    pub matches_probe: fn(&str) -> bool,
    pub updating: Option<&'static Updating>,
}

impl Runtime {
    pub const ALL: [Runtime; 7] = [
        Self::Rust,
        Self::Go,
        Self::Zig,
        Self::Python,
        Self::Bun,
        Self::Node,
        Self::Custom,
    ];

    pub(super) fn profile(self) -> &'static Profile {
        let profile = match self {
            Self::Bun => &javascript::BUN,
            Self::Node => &javascript::NODE,
            Self::Rust => &rust::PROFILE,
            Self::Go => &go::PROFILE,
            Self::Python => &python::PROFILE,
            Self::Zig => &zig::PROFILE,
            Self::Custom => &custom::PROFILE,
        };
        assert_eq!(profile.runtime, self);

        assert_eq!(
            profile.test_command.is_none(),
            profile.extensions.is_empty()
        );
        profile
    }

    pub fn name(self) -> &'static str {
        self.profile().name
    }

    pub fn probe_format(self) -> &'static str {
        let text = self.profile().probe_format;
        assert!(!text.is_empty());
        assert!(text.len() <= crate::PROBE_BYTES_MAX);
        text
    }

    pub fn matches_probe(self, probe: &str) -> bool {
        !probe.is_empty()
            && probe.len() <= crate::PROBE_BYTES_MAX
            && (self.profile().matches_probe)(probe)
    }

    pub fn is_test(self, path: &str) -> bool {
        let Some((_, ext)) = path.rsplit_once('.') else {
            return false;
        };
        let name = path.rsplit('/').next().unwrap_or(path);
        let profile = self.profile();
        profile.extensions.contains(&ext) && (profile.test)(name, path)
    }
}

fn uses_bun(has: impl Fn(&str) -> bool, package: &serde_json::Value) -> bool {
    has("bun.lock")
        || has("bun.lockb")
        || has("bunfig.toml")
        || package["packageManager"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun@"))
        || package["scripts"]["test"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun test"))
}

pub(crate) fn choices(
    has: impl Fn(&str) -> bool + Copy,
    count: impl Fn(Runtime) -> usize,
    package: &serde_json::Value,
    selected: Option<Runtime>,
) -> Result<Vec<Choice>> {
    use Runtime::*;
    let bun = uses_bun(has, package);

    let mut found = Vec::new();
    for runtime in Runtime::ALL {
        let profile = runtime.profile();
        let names = profile.manifests;
        assert!(!names.is_empty());
        assert!(!profile.name.is_empty());
        assert!(profile.name.bytes().all(|b| b.is_ascii_lowercase()));
        if let Some(rt) = selected {
            if rt != runtime {
                continue;
            }
        } else if runtime == Custom || runtime == Bun && !bun || runtime == Node && bun {
            continue;
        }
        let manifest = names
            .iter()
            .copied()
            .find(|name| has(name))
            .unwrap_or_default();
        if profile.manifest_required && manifest.is_empty() {
            continue;
        }
        let sources = count(runtime);
        if sources > 0 {
            found.push(Choice {
                runtime,
                manifest: manifest.to_string(),
                sources,
            });
        }
    }
    if found.iter().any(|c| !c.manifest.is_empty()) {
        found.retain(|c| !c.manifest.is_empty());
    }
    ensure!(
        !found.is_empty(),
        "no eligible source files for a detected runtime, check --runtime or commit .symbiote.json"
    );
    assert!(found.len() <= Runtime::ALL.len());
    assert!(found.iter().all(|c| c.sources > 0));
    if let Some(selected) = selected {
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].runtime, selected);
    } else {
        assert!(found.iter().all(|c| c.runtime != Custom));
        assert!(
            !found.iter().any(|c| c.runtime == Node) || !found.iter().any(|c| c.runtime == Bun)
        );
    }
    Ok(found)
}
