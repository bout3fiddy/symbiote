use super::{AdvisoryLedger, DAY_MS, Schedule};
use crate::git::scratch;
use crate::line::Bug;
use crate::line::Draft;
use crate::lockfiles::{OVERRIDES, parse_bun_lock, read_bun_lock};
use crate::profile::argv;
use crate::project::{Installed, Patch, lines_changed, replace};
use crate::{Base, Plan, Repo, Runtime, Snapshot, bounded};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use symbiote_core::advisory::{
    AdvisoryRecord, Declared, LOCKED_PACKAGES_MAX, LockedPackage, compatible,
};
use symbiote_core::{Change, Claim, Edit, FindingKind, Severity, Update};
use tempfile::TempDir;

const FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const FOLDERS_MAX: usize = 256;
const RESOLVE_SECS: u64 = 600;
pub const RELEASE_AGE_SECS: u64 = 72 * 60 * 60;
const LOCKFILE: &str = "bun.lock";
const MANIFEST: &str = "package.json";
const REGISTRY: &str = "https://registry.npmjs.org";
const NOT_RELEASE: &str = "the resolved package is not the published release";
const PACKAGES_ONLY: &str = "the lockfile changed beyond its packages";
const MOVED_MAX: usize = 32;

const _: () = {
    assert!(FILE_BYTES_MAX > 0);
    assert!(FOLDERS_MAX > 0);
    assert!(RESOLVE_SECS > 0);
};

fn candidate(ledger: &AdvisoryLedger, item: &AdvisoryRecord) -> Option<Update> {
    let to = item.cure.clone()?;
    let is_pin = |one: &&Declared| {
        let is_exact = one.name == item.package && one.requirement == item.version;
        is_exact && one.lockfile == LOCKFILE
    };
    let pins: Vec<_> = item.direct.iter().filter(is_pin).collect();
    if item.ecosystem != "npm" || pins.len() > 1 || !compatible(&item.ecosystem, &item.version, &to)
    {
        return None;
    }
    let pin = pins.first();
    assert!(!item.package.is_empty());
    assert_ne!(item.version, to);
    let held = |other: &&AdvisoryRecord| {
        (&other.ecosystem, &other.package, &other.version)
            == (&item.ecosystem, &item.package, &item.version)
    };
    let ids = ledger.items.iter().filter(held);
    let ids = ids.filter(|other| other.cure.is_some());
    Some(Update {
        ids: ids.map(|other| other.id.clone()).collect(),
        package: item.package.clone(),
        from: item.version.clone(),
        to,
        lockfile: LOCKFILE.into(),
        manifest: pin.map_or(MANIFEST, |pin| &pin.manifest).into(),
        section: pin.map_or("", |pin| &pin.section).into(),
        lock: String::new(),
    })
}

fn named(entry: &Value) -> Option<(&str, &str)> {
    let named = entry[0].as_str()?.rsplit_once('@')?;
    assert!(entry.is_array());
    assert!(!named.1.contains('@'));
    Some(named)
}

fn patched<'a>(patches: &Value, lock: &'a Value) -> Vec<(&'a String, &'a Value)> {
    let names = patches.as_object().into_iter().flatten();
    let names: Vec<_> = names
        .filter_map(|(spec, _)| spec.rsplit_once('@'))
        .collect();
    let is_named = |entry| {
        let found = named(entry);
        found.is_some_and(|(name, _)| names.iter().any(|(one, _)| *one == name))
    };
    let all = lock["packages"].as_object().into_iter().flatten();
    let found: Vec<_> = all.filter(|(_, entry)| is_named(entry)).collect();
    assert!(!names.is_empty() || found.is_empty());
    assert!(found.iter().all(|(_, entry)| entry.is_array()));
    found
}

fn is_plain(lock: &Value, update: &Update) -> bool {
    let spec = format!("{}@{}", update.package, update.from);
    let inner = format!("/{}", update.package);
    let is_plain = |(at, entry): (&String, &Value)| {
        (*at == update.package || at.ends_with(&inner))
            && entry.as_array().is_some_and(|entry| entry.len() == 4)
            && entry[1] == ""
            && entry[2].is_object()
    };
    let packages = lock["packages"].as_object();
    let mut held = packages
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry[0] == *spec);
    assert!(!update.package.is_empty());
    assert!(!update.from.is_empty());
    held.clone().next().is_some() && held.all(is_plain)
}

impl Repo {
    pub(super) fn line_up_updates(
        &self,
        ledger: &AdvisoryLedger,
        runtime: Option<Runtime>,
        now_ms: u64,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Schedule> {
        let mut wanted = BTreeMap::new();
        for item in &ledger.items {
            if let Some(update) = candidate(ledger, item) {
                let is_locked = update.section.is_empty();
                let key = (is_locked, update.package.clone(), update.from.clone());
                wanted.entry(key).or_insert((update, item.severity));
            }
        }
        let mut drafts = vec![];
        let base = self.base()?;
        if !wanted.is_empty()
            && let Ok(inventory) = self.discover_base(base.clone(), runtime)
        {
            let read = |path: &str| -> Result<String> {
                let blob = format!("{}:{path}", base.head);
                let raw = self.bytes(&["cat-file", "blob", &blob], vec![], FILE_BYTES_MAX)?;
                Ok(String::from_utf8(raw)?)
            };
            let run = inventory.selection();
            let is_bun = |choice: &&crate::Choice| choice.runtime == run;
            let mut choices = inventory.choices.iter().filter(is_bun);
            let is_run = choices.any(|choice| choice.manifest == LOCKFILE);
            let text = is_run.then(|| read(LOCKFILE)).transpose()?;
            let lock = text.as_deref().and_then(read_bun_lock).unwrap_or_default();
            let text = text.unwrap_or_default();
            let is_wanted = |update: &Update| {
                inventory.guidance.takes_update(update) && is_plain(&lock, update)
            };
            for (mut update, severity) in wanted.into_values().filter(|(one, _)| is_wanted(one)) {
                update.lock = digest([&*read(&update.manifest)?, &text]);
                drafts.push(drafted(update, run, severity));
            }
        }
        assert!(drafts.len() <= ledger.items.len());
        let at_ms = ledger.scanned_ms.saturating_add(DAY_MS);
        let schedule = Schedule {
            at_ms,
            has_work: false,
        };
        self.list_updates(&drafts, (now_ms, schedule), check)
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
        "const at=new Bun.Glob('**/node_modules/'+{name}+'/package.json');const seen=[];\
         for(const one of at.scanSync({{dot:true}})){{const is=await Bun.file(one).json();\
         seen.push(is.name==={name}&&is.version)}}\
         if(seen.length&&!seen.includes({version})){{\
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
    if update.section.is_empty() {
        return Ok(text.to_owned());
    }
    if update.section == OVERRIDES && wanted[OVERRIDES][&update.package].is_null() {
        return forcing(text, wanted, update);
    }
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

fn forcing(text: &str, mut wanted: Value, update: &Update) -> Result<String> {
    let entry = format!("{}: {}", json!(update.package), json!(update.to));
    let end = ["\n", "\r\n"][usize::from(text.contains("\r\n"))];
    let second = text.lines().nth(1).unwrap_or_default();
    let step = &second[..second.len() - second.trim_start().len()];
    let forced = wanted.as_object_mut().context("no manifest")?;
    let is_known = forced.contains_key(OVERRIDES);
    let forced = forced.entry(OVERRIDES).or_insert(json!({}));
    let forced = forced.as_object_mut().context("no overrides")?;
    let comma = if forced.is_empty() { "" } else { "," };
    forced.insert(update.package.clone(), json!(update.to));
    let is_it = |text: &String| serde_json::from_str::<Value>(text).ok().as_ref() == Some(&wanted);
    let found = if is_known {
        let mut opened = text.match_indices("\"overrides\"").filter_map(|(at, _)| {
            let (head, rest) = text.split_at(at + text[at..].find('{')? + 1);
            Some(format!("{head}{end}{step}{step}{entry}{comma}{rest}"))
        });
        opened.find(is_it).unwrap_or_default()
    } else {
        let body = text.trim_end().strip_suffix('}').context("no manifest")?;
        let body = body.trim_end();
        let forced = format!("\"overrides\": {{{end}{step}{step}{entry}{end}{step}}}");
        format!("{body},{end}{step}{forced}{}", &text[body.len()..])
    };
    ensure!(is_it(&found), "cannot add the override alone");
    assert!(found.len() > text.len());
    assert!(found.contains(&entry));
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
    pub other_published: Option<String>,
    pub edit: Edit,
    pub gone: Vec<LockedPackage>,
    pub come: Vec<LockedPackage>,
    pub locked: Vec<LockedPackage>,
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
        let is_open = guidance.takes_update(update);
        ensure!(is_open, "the policy shuts the update out of its files");
        let read = |path: &str| -> Result<String> {
            let raw = bounded(&self.path().join(path), FILE_BYTES_MAX)?;
            Ok(String::from_utf8(raw)?)
        };
        let lock = read(&update.lockfile)?;
        let parsed = read_bun_lock(&lock).context("unreadable lockfile")?;
        ensure!(
            is_plain(&parsed, update),
            "the lockfile no longer holds the old version"
        );
        let held = parsed["packages"].as_object().into_iter().flatten();
        let mut held = held.filter_map(|(_, entry)| named(entry));
        let is_near = |(name, version): (&str, &str)| {
            name != update.package || version == update.to || compatible("npm", version, &update.to)
        };
        let is_near = update.section != OVERRIDES || held.all(is_near);
        ensure!(is_near, "an override would force another major version");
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
        let (mut files, mut before, mut texts) = (vec![], vec![], vec![]);
        for path in paths {
            let into = self.path().join(path);
            assert!(into.starts_with(self.path()));
            let old = String::from_utf8(bounded(&into, FILE_BYTES_MAX)?)?;
            let mut text = old.clone();
            for one in edit.edits.iter().filter(|one| one.path == *path) {
                let done = replace(path, &text, &one.before, &one.after);
                text = done.map_err(anyhow::Error::msg)?;
            }
            if text != old {
                fs::write(into, &text)?;
                for (list, contents) in [(&mut before, old), (&mut files, text.clone())] {
                    list.push(Patch {
                        path: path.clone(),
                        mode: plan.mode(path)?,
                        contents,
                    });
                }
            }
            texts.push(text);
        }
        assert!(!files.is_empty());
        let resolved = digest(texts.iter().map(String::as_str));
        ensure!(resolved == change.resolved, "not the files resolved");
        let installed = installed_command(&update.package, &update.to);
        let install = install_command("--frozen-lockfile");
        let new = Installed {
            edit: edit.clone(),
            files,
            recipe: plan.recipe.clone(),
            before,
        };
        plan.install(install, installed, new)
    }
}

impl Resolution {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn config(&self) -> Value {
        assert!(!self.update.package.is_empty());
        assert!(self.dir.path().join(&self.update.manifest).is_file());
        let mut command = install_command("--lockfile-only");
        command.push(format!("--minimum-release-age={RELEASE_AGE_SECS}"));
        command.push(format!(
            "--minimum-release-age-excludes={}",
            self.update.package
        ));
        json!({"command": command, "registry": REGISTRY, "manifest": MANIFEST,
            "package": self.update.package, "version": self.update.to,
            "lockfile": LOCKFILE, "seconds": RESOLVE_SECS, "moved_max": MOVED_MAX})
    }

    pub fn accept(&self, answer: &str) -> Result<Option<Resolved>> {
        assert!(!self.manifest.is_empty());
        assert!(self.lock["packages"].is_object());
        let (releases, resolved) = answer.split_once('\n').context("no release")?;
        let releases: BTreeMap<String, Release> = serde_json::from_str(releases)?;
        ensure!(resolved.len() <= FILE_BYTES_MAX, "oversized lockfile");
        let after = read_bun_lock(resolved).context("unreadable resolved lockfile")?;
        let update = &self.update;
        let (held, now) = (parse_bun_lock(&self.old[1]), parse_bun_lock(resolved));
        ensure!(now.len() <= LOCKED_PACKAGES_MAX, "too many packages");
        let is_own = |one: &LockedPackage, version: &str| {
            one.name == update.package && one.version == version
        };
        if now.iter().any(|one| is_own(one, &update.from)) {
            return Ok(None);
        }
        let less = |all: &[LockedPackage], other: &[LockedPackage]| -> Vec<LockedPackage> {
            let left = all.iter().filter(|one| !other.contains(one));
            left.cloned().collect()
        };
        let (gone, mut come) = (less(&held, &now), less(&now, &held));
        if !come.iter().any(|one| is_own(one, &update.to)) {
            come.extend(now.iter().find(|one| is_own(one, &update.to)).cloned());
        }
        let patches = &self.lock["patchedDependencies"];
        let is_kept = patched(patches, &self.lock) == patched(patches, &after);
        ensure!(is_kept, "a patched package would move");
        let mut expected = self.lock.clone();
        if let Some(held) = self.declared(&mut expected)? {
            held[&update.package] = update.to.as_str().into();
        }
        expected["packages"] = after["packages"].clone();
        ensure!(expected == after, PACKAGES_ONLY);
        ensure!(now.iter().any(|one| is_own(one, &update.to)), NOT_RELEASE);
        let (published, other_published) = self.published((&after, &now), &releases)?;
        let new = [&self.manifest[..], resolved];
        let mut edits = vec![];
        for (at, path) in [&update.manifest, &update.lockfile].into_iter().enumerate() {
            if self.old[at] != new[at] {
                edits.extend(lines_changed(path, (&self.old[at], new[at]))?);
            }
        }
        assert!(!edits.is_empty());
        let own = releases.get(&format!("{}@{}", update.package, update.to));
        let change = Change {
            update: update.clone(),
            integrity: own.context(NOT_RELEASE)?.integrity.clone(),
            published,
            resolved: digest(new),
        };
        let edit = Edit {
            invariant: None,
            test: None,
            edits,
            parts: vec![],
        };
        Ok(Some(Resolved {
            change,
            other_published,
            edit,
            gone,
            come,
            locked: now,
        }))
    }

    fn declared<'a>(&self, lock: &'a mut Value) -> Result<Option<&'a mut Value>> {
        let folder = self.update.manifest.strip_suffix(MANIFEST);
        let folder = folder.context("no manifest")?.trim_end_matches('/');
        assert!(lock["workspaces"].is_object());
        assert!(!folder.starts_with('/'));
        Ok(match &*self.update.section {
            "" => None,
            OVERRIDES => Some(&mut lock[OVERRIDES]),
            section => Some(&mut lock["workspaces"][folder][section]),
        })
    }

    fn published(
        &self,
        (after, now): (&Value, &[LockedPackage]),
        releases: &BTreeMap<String, Release>,
    ) -> Result<(String, Option<String>)> {
        let spec = |one: &LockedPackage| format!("{}@{}", one.name, one.version);
        let known: BTreeSet<_> = now.iter().map(spec).collect();
        let own = format!("{}@{}", self.update.package, self.update.to);
        let published = &releases.get(&own).context(NOT_RELEASE)?.published;
        let mut other = None;
        let held = after["packages"].as_object().context("no packages")?;
        for (at, entry) in held {
            if self.lock["packages"][at] == *entry && entry[0] != *own {
                continue;
            }
            let spec = entry[0].as_str().filter(|spec| known.contains(*spec));
            let release = spec.and_then(|spec| releases.get(spec));
            let release = release.context(NOT_RELEASE)?;
            let path = release.tarball.strip_prefix(REGISTRY);
            let due = json!([entry[0], "", entry[2], release.integrity]);
            let is_release = path.is_some_and(|at| at.starts_with('/')) && entry[2].is_object();
            ensure!(is_release && *entry == due, NOT_RELEASE);
            if entry[0] != *own {
                other = other.max(Some(&release.published));
            }
        }
        let newest = published.max(other.unwrap_or(published));
        assert!(!releases.is_empty());
        assert!(releases.values().any(|one| one.published == *newest));
        Ok((newest.clone(), other.cloned()))
    }
}
