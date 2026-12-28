use super::AdvisoryLedger;
use crate::git::scratch;
use crate::lockfiles::read_bun_lock;
use crate::profile::{Updating, updating};
use crate::{Plan, Repo, Runtime, Snapshot};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Component, Path};
use symbiote_core::advisory::{LockedPackage, compatible};
use tempfile::TempDir;

const FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const FOLDERS_MAX: usize = 256;
const RELEASE_AGE_SECS: u64 = 72 * 60 * 60;
const RESOLVE_SECS: u64 = 600;
pub const REGISTRY: &str = "https://registry.npmjs.org";
const NOT_RELEASE: &str = "the resolved package is not the published release";
const PINNED_ONLY: &str = "a declaration that is not an exact version is not supported yet";
const ENTRY_ONLY: &str = "a lock change beyond this package's own entry is not supported yet";

const _: () = {
    assert!(FILE_BYTES_MAX > 0);
    assert!(FOLDERS_MAX > 0);
    assert!(RESOLVE_SECS > 0);
};

#[derive(Clone, Debug, Serialize)]
pub struct Update {
    pub id: String,
    pub package: String,
    pub from: String,
    pub to: String,
    pub lockfile: String,
    pub manifest: String,
    pub section: String,
}

pub fn choose(ledger: &AdvisoryLedger, id: &str) -> Result<Update> {
    let named = |item: &&symbiote_core::advisory::AdvisoryRecord| {
        item.id == id || item.aliases.iter().any(|alias| alias == id)
    };
    let mut items = ledger.items.iter().filter(named).peekable();
    ensure!(items.peek().is_some(), "no known hole is called {id}");
    let item = items.find(|item| !item.direct.is_empty());
    let item = item.context("no direct dependency carries it")?;
    let [declared] = &item.direct[..] else {
        bail!("a package declared more than once is not supported yet");
    };
    let is_pinned = declared.name == item.package && declared.requirement == item.version;
    ensure!(is_pinned, PINNED_ONLY);
    let to = item.cure.clone();
    let to = to.context("no version cures every known hole")?;
    ensure!(
        compatible(&item.ecosystem, &item.version, &to),
        "{to} is not a stable, compatible successor of {}",
        item.version
    );
    assert!(!item.package.is_empty());
    assert_ne!(item.version, to);
    assert!(declared.manifest.ends_with("package.json"));
    Ok(Update {
        id: item.id.clone(),
        package: item.package.clone(),
        from: item.version.clone(),
        to,
        lockfile: declared.lockfile.clone(),
        manifest: declared.manifest.clone(),
        section: declared.section.clone(),
    })
}

fn declaring(text: &str, update: &Update) -> Result<String> {
    let mut wanted: Value = serde_json::from_str(text)?;
    let slot = wanted
        .get_mut(&update.section)
        .and_then(|section| section.get_mut(&update.package));
    let slot = slot.context("the manifest no longer declares it")?;
    ensure!(*slot == *update.from, "the declaration has changed");
    *slot = update.to.as_str().into();
    let (old, new) = (json!(update.from), json!(update.to));
    let (old, new) = (old.to_string(), new.to_string());
    let edited = text.match_indices(&old).map(|(at, _)| {
        let rest = &text[at + old.len()..];
        format!("{}{new}{rest}", &text[..at])
    });
    let mut edited = edited
        .filter(|edited| serde_json::from_str::<Value>(edited).ok().as_ref() == Some(&wanted));
    let found = edited
        .next()
        .context("cannot change the declaration alone")?;
    assert!(!found.is_empty());
    assert!(serde_json::from_str::<Value>(&found).is_ok());
    Ok(found)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    integrity: String,
    tarball: String,
}

pub struct Resolution {
    dir: TempDir,
    update: Update,
    updating: &'static Updating,
    runtime: Runtime,
    registry: String,
    lock: Value,
    manifest: String,
}

impl Repo {
    pub fn resolution(&self, head: &str, update: &Update, registry: &str) -> Result<Resolution> {
        let (runtime, updating) = updating(&update.lockfile)?;
        ensure!(
            update.lockfile == updating.lockfile,
            "a lockfile in a subfolder is not supported yet"
        );
        ensure!(
            update.manifest == "package.json",
            "a manifest in a subfolder is not supported yet"
        );
        let is_web = registry.starts_with("https://") || registry.starts_with("http://");
        let is_bare = !registry.contains(['@', '?', '#', ' ']) && !registry.ends_with('/');
        ensure!(is_web && is_bare, "give the registry as a plain address");
        let read = |path: &str| -> Result<String> {
            let blob = format!("{head}:{path}");
            let raw = self.bytes(&["cat-file", "blob", &blob], vec![], FILE_BYTES_MAX)?;
            Ok(String::from_utf8(raw)?)
        };
        let lock = read(&update.lockfile)?;
        let parsed = read_bun_lock(&lock).context("unreadable lockfile")?;
        let folders = parsed["workspaces"].as_object().context("no workspaces")?;
        ensure!(folders.len() <= FOLDERS_MAX, "too many workspaces");
        let dir = scratch()?;
        fs::write(dir.path().join(updating.lockfile), &lock)?;
        let mut manifest = None;
        for folder in folders.keys() {
            let path = Path::new(folder).join("package.json");
            let is_inside = path
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            ensure!(is_inside, "a workspace outside the project");
            let full = path.display().to_string();
            let mut text = read(&full)?;
            if full == update.manifest {
                text = declaring(&text, update)?;
                manifest = Some(text.clone());
            }
            let into = dir.path().join(&path);
            fs::create_dir_all(into.parent().context("no folder")?)?;
            fs::write(into, text)?;
        }
        assert!(dir.path().join(updating.lockfile).is_file());
        Ok(Resolution {
            dir,
            update: update.clone(),
            updating,
            runtime,
            registry: registry.to_owned(),
            lock: parsed,
            manifest: manifest.context("the lockfile knows no such manifest")?,
        })
    }
}

impl Resolution {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn runtime(&self) -> Runtime {
        self.runtime
    }

    pub fn config(&self) -> Value {
        assert!(!self.registry.is_empty());
        assert!(self.dir.path().join(&self.update.manifest).is_file());
        json!({"command": (self.updating.resolve)(&self.registry), "registry": self.registry,
            "package": self.update.package, "version": self.update.to,
            "lockfile": self.updating.lockfile, "age_secs": RELEASE_AGE_SECS,
            "seconds": RESOLVE_SECS})
    }

    pub fn candidate<'a>(&self, answer: &'a str) -> Result<(LockedPackage, &'a str)> {
        assert!(!self.manifest.is_empty());
        assert!(self.lock["packages"].is_object());
        let (release, resolved) = answer.split_once('\n').context("no release")?;
        let release: Release = serde_json::from_str(release)?;
        ensure!(resolved.len() <= FILE_BYTES_MAX, "oversized lockfile");
        let after = read_bun_lock(resolved).context("unreadable resolved lockfile")?;
        let update = &self.update;
        let name = &update.package;
        let (was, is) = (&self.lock["packages"][name], &after["packages"][name]);
        let spec = |version: &str| format!("{name}@{version}");
        let is_plain = was.as_array().is_some_and(|entry| entry.len() == 4) && was[2].is_object();
        ensure!(is_plain && was[0] == spec(&update.from), ENTRY_ONLY);
        ensure!(
            is[0] == spec(&update.to),
            "{name} did not move to {}",
            update.to
        );
        let path = release.tarball.strip_prefix(&self.registry);
        ensure!(path.is_some_and(|at| at.starts_with('/')), NOT_RELEASE);
        let is_default = self.registry == REGISTRY;
        let source = if is_default { "" } else { &release.tarball };
        ensure!(
            is[1] == source && is[3] == release.integrity.as_str(),
            NOT_RELEASE
        );
        let mut expected = self.lock.clone();
        expected["workspaces"][""][&update.section][name] = update.to.as_str().into();
        expected["packages"][name] = json!([spec(&update.to), source, was[2], release.integrity]);
        ensure!(expected == after, ENTRY_ONLY);
        let moved = LockedPackage {
            ecosystem: "npm".into(),
            name: name.clone(),
            version: update.to.clone(),
        };
        Ok((moved, resolved))
    }

    pub fn apply(&self, plan: &mut Plan, snapshot: &Snapshot, resolved: &str) -> Result<()> {
        let update = &self.update;
        assert!(plan.installed.is_none());
        let mut hash = Sha256::new();
        for (path, text) in [
            (&update.manifest, &self.manifest[..]),
            (&update.lockfile, resolved),
        ] {
            let into = snapshot.path().join(path);
            assert!(into.starts_with(snapshot.path()));
            ensure!(into.is_file(), "the snapshot holds no {path}");
            fs::write(into, text)?;
            hash.update(path.as_bytes());
            hash.update(b"\0");
            hash.update(text.as_bytes());
            hash.update(b"\0");
        }
        assert!(!resolved.is_empty());
        let installed = (self.updating.installed)(&update.package, &update.to);
        let install = (self.updating.install)(&self.registry);
        plan.install(install, installed, format!("{:x}", hash.finalize()))
    }
}
