use super::AdvisoryLedger;
use crate::git::scratch;
use crate::lockfiles::read_bun_lock;
use crate::profile::argv;
use crate::project::{Installed, Patch, lines_changed, replace};
use crate::{Base, Plan, Snapshot, bounded};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Component, Path};
use symbiote_core::advisory::{AdvisoryRecord, LockedPackage, compatible};
use symbiote_core::{Change, Edit, Update};
use tempfile::TempDir;

const FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const FOLDERS_MAX: usize = 256;
const RELEASE_AGE_SECS: u64 = 72 * 60 * 60;
const RESOLVE_SECS: u64 = 600;
const LOCKFILE: &str = "bun.lock";
pub const REGISTRY: &str = "https://registry.npmjs.org";
const NOT_RELEASE: &str = "the resolved package is not the published release";
const PINNED_ONLY: &str = "a declaration that is not an exact version is not supported yet";
const ENTRY_ONLY: &str = "a lock change beyond this package's own entry is not supported yet";

const _: () = {
    assert!(FILE_BYTES_MAX > 0);
    assert!(FOLDERS_MAX > 0);
    assert!(RESOLVE_SECS > 0);
};

pub fn choose(ledger: &AdvisoryLedger, id: &str, registry: &str) -> Result<Update> {
    let named =
        |item: &&AdvisoryRecord| item.id == id || item.aliases.iter().any(|alias| alias == id);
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
    let held = |other: &&AdvisoryRecord| {
        (&other.ecosystem, &other.package, &other.version)
            == (&item.ecosystem, &item.package, &item.version)
    };
    let ids = ledger
        .items
        .iter()
        .filter(held)
        .map(|other| other.id.clone());
    Ok(Update {
        ids: ids.collect(),
        registry: registry.to_owned(),
        package: item.package.clone(),
        from: item.version.clone(),
        to,
        lockfile: declared.lockfile.clone(),
        manifest: declared.manifest.clone(),
        section: declared.section.clone(),
    })
}

fn install_command(flag: &str, registry: &str) -> Vec<String> {
    let mut args = argv("bun install --ignore-scripts");
    args.extend([flag.to_owned(), format!("--registry={registry}")]);
    assert!(flag.starts_with("--"));
    assert!(!registry.is_empty());
    args
}

fn installed_command(name: &str, version: &str) -> Vec<String> {
    let (name, version) = (json!(name), json!(version));
    let script = format!(
        "const fs=require('fs');const at='node_modules/'+{name}+'/package.json';\
         const is=fs.existsSync(at)&&JSON.parse(fs.readFileSync(at));\
         if(!is||is.name!=={name}||is.version!=={version}){{\
         console.log('not installed: '+{name});process.exit(1)}}"
    );
    assert!(script.contains("process.exit(1)"));
    vec!["bun".into(), "-e".into(), script]
}

fn digest(files: &[Patch]) -> String {
    let mut hasher = Sha256::new();
    for file in files {
        hasher.update(&file.contents);
        hasher.update(b"\0");
    }
    assert!(!files.is_empty());
    format!("{:x}", hasher.finalize())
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
    published: String,
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub change: Change,
    pub edit: Edit,
}

pub struct Resolution {
    dir: TempDir,
    update: Update,
    lock: Value,
    old: [String; 2],
    manifest: String,
}

impl Snapshot {
    pub fn resolution(&self, base: &Base, update: &Update) -> Result<Resolution> {
        assert!(self.path().is_dir());
        assert!(self.repo.root.is_absolute());
        let guidance = self.repo.discover_base(base.clone(), None)?.guidance;
        let is_open = [&update.manifest, &update.lockfile]
            .iter()
            .all(|path| guidance.permits(path));
        ensure!(is_open, "the policy shuts the update out of its files");
        ensure!(
            update.lockfile == LOCKFILE,
            "only a bun.lock at the root is supported yet"
        );
        ensure!(
            update.manifest == "package.json",
            "a manifest in a subfolder is not supported yet"
        );
        let registry = &update.registry;
        let is_web = registry.starts_with("https://") || registry.starts_with("http://");
        let is_bare = !registry.contains(['@', '?', '#', ' ']) && !registry.ends_with('/');
        ensure!(is_web && is_bare, "give the registry as a plain address");
        let read = |path: &str| -> Result<String> {
            let raw = bounded(&self.path().join(path), FILE_BYTES_MAX)?;
            Ok(String::from_utf8(raw)?)
        };
        let lock = read(&update.lockfile)?;
        let parsed = read_bun_lock(&lock).context("unreadable lockfile")?;
        let folders = parsed["workspaces"].as_object().context("no workspaces")?;
        ensure!(folders.len() <= FOLDERS_MAX, "too many workspaces");
        let dir = scratch()?;
        fs::write(dir.path().join(LOCKFILE), &lock)?;
        let mut texts = None;
        for folder in folders.keys() {
            let path = Path::new(folder).join("package.json");
            let is_inside = path
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            ensure!(is_inside, "a workspace outside the project");
            let full = path.display().to_string();
            let mut text = read(&full)?;
            if full == update.manifest {
                let new = declaring(&text, update)?;
                texts = Some((std::mem::replace(&mut text, new.clone()), new));
            }
            let into = dir.path().join(&path);
            fs::create_dir_all(into.parent().context("no folder")?)?;
            fs::write(into, text)?;
        }
        assert!(dir.path().join(LOCKFILE).is_file());
        assert!(!update.package.is_empty());
        let (was, manifest) = texts.context("the lockfile knows no such manifest")?;
        Ok(Resolution {
            dir,
            update: update.clone(),
            lock: parsed,
            old: [was, lock],
            manifest,
        })
    }
}

impl Snapshot {
    pub fn install(&self, plan: &mut Plan, (change, edit): (&Change, &Edit)) -> Result<()> {
        assert!(plan.installed.is_none());
        let update = &change.update;
        let paths = [&update.manifest, &update.lockfile];
        let is_ours = |path: &String| paths.contains(&path);
        ensure!(
            edit.edits.iter().all(|one| is_ours(&one.path)),
            "an update changes its manifest and lockfile alone"
        );
        let mut files = vec![];
        for path in paths {
            let into = self.path().join(path);
            assert!(into.starts_with(self.path()));
            let mut text = String::from_utf8(bounded(&into, FILE_BYTES_MAX)?)?;
            for one in edit.edits.iter().filter(|one| one.path == *path) {
                let done = replace(path, &text, &one.before, &one.after);
                text = done.map_err(anyhow::Error::msg)?;
            }
            fs::write(into, &text)?;
            files.push(Patch {
                path: path.clone(),
                mode: plan.mode(path)?,
                contents: text,
            });
        }
        assert_eq!(files.len(), paths.len());
        ensure!(digest(&files) == change.resolved, "not the files resolved");
        let installed = installed_command(&update.package, &update.to);
        let install = install_command("--frozen-lockfile", &update.registry);
        let edit = edit.clone();
        plan.install(install, installed, Installed { edit, files })
    }
}

impl Resolution {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn config(&self) -> Value {
        assert!(!self.update.registry.is_empty());
        assert!(self.dir.path().join(&self.update.manifest).is_file());
        let registry = &self.update.registry;
        let command = install_command("--lockfile-only", registry);
        json!({"command": command, "registry": registry,
            "package": self.update.package, "version": self.update.to,
            "lockfile": LOCKFILE, "age_secs": RELEASE_AGE_SECS,
            "seconds": RESOLVE_SECS})
    }

    pub fn accept(&self, answer: &str) -> Result<Resolved> {
        assert!(!self.manifest.is_empty());
        assert!(self.lock["packages"].is_object());
        let (release, resolved) = answer.split_once('\n').context("no release")?;
        let release: Release = serde_json::from_str(release)?;
        ensure!(resolved.len() <= FILE_BYTES_MAX, "oversized lockfile");
        let after = read_bun_lock(resolved).context("unreadable resolved lockfile")?;
        let update = &self.update;
        let name = &update.package;
        let was = &self.lock["packages"][name];
        let spec = |version: &str| format!("{name}@{version}");
        let is_plain = was.as_array().is_some_and(|entry| entry.len() == 4) && was[2].is_object();
        ensure!(is_plain && was[0] == spec(&update.from), ENTRY_ONLY);
        let path = release.tarball.strip_prefix(&update.registry);
        ensure!(path.is_some_and(|at| at.starts_with('/')), NOT_RELEASE);
        let is_default = update.registry == REGISTRY;
        let source = if is_default { "" } else { &release.tarball };
        let mut expected = self.lock.clone();
        expected["workspaces"][""][&update.section][name] = update.to.as_str().into();
        expected["packages"][name] = json!([spec(&update.to), source, was[2], release.integrity]);
        ensure!(expected == after, ENTRY_ONLY);
        let new = [&self.manifest[..], resolved];
        let mut edits = vec![];
        let mut files = vec![];
        for (at, path) in [&update.manifest, &update.lockfile].into_iter().enumerate() {
            edits.extend(lines_changed(path, (&self.old[at], new[at]))?);
            files.push(Patch {
                path: path.clone(),
                mode: "100644".into(),
                contents: new[at].to_owned(),
            });
        }
        assert_eq!(edits.len() >= 2, files.len() == 2);
        let change = Change {
            update: update.clone(),
            integrity: release.integrity,
            published: release.published,
            resolved: digest(&files),
        };
        let edit = Edit {
            invariant: None,
            test: None,
            edits,
        };
        Ok(Resolved { change, edit })
    }
}

impl Resolved {
    pub fn package(&self) -> LockedPackage {
        let update = &self.change.update;
        assert!(!update.package.is_empty());
        assert_ne!(update.from, update.to);
        LockedPackage {
            ecosystem: "npm".into(),
            name: update.package.clone(),
            version: update.to.clone(),
        }
    }
}
