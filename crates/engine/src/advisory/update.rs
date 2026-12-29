use super::AdvisoryLedger;
use crate::git::scratch;
use crate::line::Bug;
use crate::line::Draft;
use crate::lockfiles::read_bun_lock;
use crate::profile::argv;
use crate::project::{Installed, Patch, lines_changed, replace};
use crate::{Base, Plan, Repo, Runtime, Snapshot, bounded};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use symbiote_core::advisory::{AdvisoryRecord, compatible};
use symbiote_core::{Change, Claim, Edit, FindingKind, Severity, Update};
use tempfile::TempDir;

const FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const FOLDERS_MAX: usize = 256;
const RESOLVE_SECS: u64 = 600;
const LOCKFILE: &str = "bun.lock";
const REGISTRY: &str = "https://registry.npmjs.org";
const NOT_RELEASE: &str = "the resolved package is not the published release";
const ENTRY_ONLY: &str = "a lock change beyond this package's own entry is not supported yet";

const _: () = {
    assert!(FILE_BYTES_MAX > 0);
    assert!(FOLDERS_MAX > 0);
    assert!(RESOLVE_SECS > 0);
};

fn candidate(ledger: &AdvisoryLedger, item: &AdvisoryRecord) -> Option<Update> {
    let [declared] = &item.direct[..] else {
        return None;
    };
    let to = item.cure.clone()?;
    let is_pinned = declared.name == item.package && declared.requirement == item.version;
    let is_root = declared.lockfile == LOCKFILE && declared.manifest == "package.json";
    if !(is_pinned && is_root && compatible(&item.ecosystem, &item.version, &to)) {
        return None;
    }
    assert!(!item.package.is_empty());
    assert_ne!(item.version, to);
    let held = |other: &&AdvisoryRecord| {
        (&other.ecosystem, &other.package, &other.version)
            == (&item.ecosystem, &item.package, &item.version)
    };
    let ids = ledger.items.iter().filter(held);
    Some(Update {
        ids: ids.map(|other| other.id.clone()).collect(),
        package: item.package.clone(),
        from: item.version.clone(),
        to,
        lockfile: declared.lockfile.clone(),
        manifest: declared.manifest.clone(),
        section: declared.section.clone(),
        lock: String::new(),
    })
}

fn is_plain(entry: &Value, name: &str, version: &str) -> bool {
    assert!(!name.is_empty());
    assert!(!version.is_empty());
    let spec = format!("{name}@{version}");
    entry.as_array().is_some_and(|entry| entry.len() == 4)
        && entry[0] == *spec
        && entry[1] == ""
        && entry[2].is_object()
}

impl Repo {
    pub(super) fn line_up_updates(
        &self,
        ledger: &AdvisoryLedger,
        runtime: Option<Runtime>,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let mut wanted = BTreeMap::new();
        for item in &ledger.items {
            if let Some(update) = candidate(ledger, item) {
                let key = (update.section.clone(), update.package.clone());
                wanted.entry(key).or_insert((update, item.severity));
            }
        }
        let mut drafts = vec![];
        if !wanted.is_empty() {
            let base = self.base()?;
            let read = |path: &str| -> Result<String> {
                let blob = format!("{}:{path}", base.head);
                let raw = self.bytes(&["cat-file", "blob", &blob], vec![], FILE_BYTES_MAX)?;
                Ok(String::from_utf8(raw)?)
            };
            let text = read(LOCKFILE)?;
            let lock = read_bun_lock(&text).context("unreadable lockfile")?;
            let root = digest([&*read("package.json")?, &text]);
            let inventory = self.discover_base(base.clone(), runtime)?;
            let run = inventory.selection();
            let is_bun = |choice: &&crate::Choice| choice.runtime == run;
            let mut choices = inventory.choices.iter().filter(is_bun);
            let is_run = choices.any(|choice| choice.manifest == LOCKFILE);
            let is_wanted = |update: &Update| {
                let entry = &lock["packages"][&update.package];
                let is_open = [&update.manifest, &update.lockfile]
                    .iter()
                    .all(|path| inventory.guidance.permits(path));
                is_run && is_open && is_plain(entry, &update.package, &update.from)
            };
            for (mut update, severity) in wanted.into_values().filter(|(one, _)| is_wanted(one)) {
                update.lock.clone_from(&root);
                drafts.push(drafted(update, run, severity));
            }
        }
        assert!(drafts.len() <= ledger.items.len());
        self.list_updates(&drafts, check)
    }
}

fn drafted(update: Update, runtime: Runtime, severity: Severity) -> Draft {
    let Update {
        package, from, to, ..
    } = &update;
    let claim = Claim {
        title: format!("Update {package} to {to}"),
        probe: format!("npm {package} {from} -> {to}"),
        kind: Some(FindingKind::Security),
        severity: Some(severity),
        ..Claim::default()
    };
    assert!(!update.ids.is_empty());
    assert_eq!(update.lockfile, LOCKFILE);
    let bug = Bug {
        target: Some(update.manifest.clone()),
        runtime: Some(runtime),
        claim: Some(claim),
        update: Some(Box::new(update)),
        ..Bug::default()
    };
    bug.draft()
}

fn install_command(flag: &str) -> Vec<String> {
    let mut args = argv("bun install --ignore-scripts");
    args.extend([flag.to_owned(), format!("--registry={REGISTRY}")]);
    assert!(flag.starts_with("--"));
    assert!(args.len() > 2);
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

fn digest<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hasher = Sha256::new();
    let mut count = 0;
    for text in texts {
        hasher.update(text);
        hasher.update(b"\0");
        count += 1;
    }
    assert_eq!(count, 2);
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
        let read = |path: &str| -> Result<String> {
            let raw = bounded(&self.path().join(path), FILE_BYTES_MAX)?;
            Ok(String::from_utf8(raw)?)
        };
        let lock = read(&update.lockfile)?;
        let parsed = read_bun_lock(&lock).context("unreadable lockfile")?;
        let folders = parsed["workspaces"].as_object().context("no workspaces")?;
        let folders = folders.keys().map(|at| Path::new(at).join("package.json"));
        let patches = parsed["patchedDependencies"].as_object();
        let patches = patches.into_iter().flat_map(|patches| patches.values());
        let patches = patches.filter_map(Value::as_str).map(PathBuf::from);
        let patches: Vec<_> = patches.collect();
        let is_patch = |path: &PathBuf| path.extension() == Some("patch".as_ref());
        ensure!(patches.iter().all(is_patch), "a patch under another ending");
        let paths: Vec<_> = folders.chain(patches).collect();
        ensure!(
            paths.len() <= FOLDERS_MAX,
            "too many workspaces and patches"
        );
        let dir = scratch()?;
        fs::write(dir.path().join(LOCKFILE), &lock)?;
        let mut texts = None;
        for path in paths {
            let is_inside = path
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            ensure!(is_inside, "a workspace or patch outside the project");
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
        let texts = files.iter().map(|file| file.contents.as_str());
        ensure!(digest(texts) == change.resolved, "not the files resolved");
        let installed = installed_command(&update.package, &update.to);
        let install = install_command("--frozen-lockfile");
        let edit = edit.clone();
        plan.install(install, installed, Installed { edit, files })
    }
}

impl Resolution {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn config(&self) -> Value {
        assert!(!self.update.package.is_empty());
        assert!(self.dir.path().join(&self.update.manifest).is_file());
        let command = install_command("--lockfile-only");
        json!({"command": command, "registry": REGISTRY,
            "package": self.update.package, "version": self.update.to,
            "lockfile": LOCKFILE, "seconds": RESOLVE_SECS})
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
        let path = release.tarball.strip_prefix(REGISTRY);
        ensure!(path.is_some_and(|at| at.starts_with('/')), NOT_RELEASE);
        let mut expected = self.lock.clone();
        expected["workspaces"][""][&update.section][name] = update.to.as_str().into();
        expected["packages"][name] = json!([spec(&update.to), "", was[2], release.integrity]);
        ensure!(expected == after, ENTRY_ONLY);
        let new = [&self.manifest[..], resolved];
        let mut edits = vec![];
        for (at, path) in [&update.manifest, &update.lockfile].into_iter().enumerate() {
            edits.extend(lines_changed(path, (&self.old[at], new[at]))?);
        }
        assert!(edits.len() >= 2);
        let change = Change {
            update: update.clone(),
            integrity: release.integrity,
            published: release.published,
            resolved: digest(new),
        };
        let edit = Edit {
            invariant: None,
            test: None,
            edits,
        };
        Ok(Resolved { change, edit })
    }
}
