use super::*;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;
use symbiote_core::pace::DAY_MS;
use symbiote_core::{
    Severity,
    advisory::{AdvisoryRecord, LockedPackage, classify, order},
};
use symbiote_engine::advisory::{AdvisorySource, Reachability, Report, Verdict, scan};
use symbiote_service::{LOOK_AGAIN_MS, LOOK_RETRY_MS, Look, look_out};

struct Local {
    name: &'static str,
    calls: usize,
    fail: bool,
}

impl AdvisorySource for Local {
    fn name(&self) -> &'static str {
        self.name
    }

    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
        self.calls += 1;
        ensure!(!self.fail, "interrupted fetch");
        assert_eq!(packages.len(), 1);
        let package = &packages[0];
        assert_eq!(package.name, "example");
        assert_eq!(package.ecosystem, "PyPI");
        Ok(vec![AdvisoryRecord {
            id: "fixture".into(),
            aliases: vec![],
            ecosystem: package.ecosystem.clone(),
            package: package.name.clone(),
            version: package.version.clone(),
            severity: Severity::Medium,
            summary: "fixture record".into(),
            fixed: "none yet".into(),
            cure: None,
            direct: vec![],
            reachable: None,
            reason: None,
        }])
    }
}

#[derive(Default)]
struct Reviewer {
    calls: usize,
    incomplete: bool,
}

impl Reachability for Reviewer {
    fn assess(
        &mut self,
        items: &[AdvisoryRecord],
        plan: &Plan,
        snapshot: &Snapshot,
    ) -> Result<Vec<Verdict>> {
        assert_eq!(items.len(), 1);
        assert!(items[0].reachable.is_none());
        assert!(items[0].reason.is_none());
        assert_eq!(plan.recipe.runtime, Runtime::Python);
        assert!(snapshot.path().join("clamp.py").exists());
        self.calls += 1;
        if self.incomplete {
            return Ok(vec![]);
        }
        Ok(vec![Verdict {
            reachable: false,
            reason: Some(plan.base.head.clone()),
        }])
    }
}

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Python))?;
    let mut source = Local {
        name: "local",
        calls: 0,
        fail: false,
    };
    let mut review = Reviewer::default();
    let runtime = Some(Runtime::Python);
    commit_lock(&repo, "1")?;
    let first = scan(&repo, &mut source, None, runtime, false)?;
    assert_eq!(first.packages_scanned, 1);
    assert_eq!(first.items[0].reachable, None);
    assert_eq!(source.calls, 1);
    let checked = scan(&repo, &mut source, Some(&mut review), runtime, false)?;
    assert_eq!(checked.items[0].reachable, Some(false));
    assert_eq!(checked.items[0].reason.as_ref(), Some(&first.head));
    assert_eq!(checked.scanned_ms, first.scanned_ms);
    let cached = scan(&repo, &mut source, Some(&mut review), runtime, false)?;
    assert_eq!(cached.items, checked.items);
    assert_eq!((source.calls, review.calls), (1, 1));
    scan(&repo, &mut source, Some(&mut review), None, false)?;
    assert_eq!((source.calls, review.calls), (1, 2));
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "next",
    ])?;
    let changed = scan(&repo, &mut source, None, runtime, false)?;
    assert_ne!(changed.head, checked.head);
    assert_eq!(changed.items[0].reachable, None);
    assert_eq!(changed.items[0].reason, None);
    let updated = scan(&repo, &mut source, Some(&mut review), runtime, false)?;
    assert_eq!(updated.items[0].reason.as_ref(), Some(&changed.head));
    assert_eq!((source.calls, review.calls), (1, 3));
    interrupted(&repo, &mut source, &mut review)?;
    source.name = "alternate";
    let switched = scan(&repo, &mut source, None, runtime, false)?;
    assert_eq!(switched.items[0].reachable, None);
    let before = source.calls;
    scan(&repo, &mut source, None, runtime, true)?;
    assert_eq!(source.calls, before + 1);
    commit_lock(&repo, "2")?;
    let changed = scan(&repo, &mut source, None, runtime, false)?;
    assert_eq!(changed.items[0].version, "2");
    assert_ne!(changed.lock_hash, switched.lock_hash);
    assert_eq!(source.calls, before + 2);
    let file = repo.state_dir.join("advisories.json");
    fs::write(&file, serde_json::to_vec(&changed)?)?;
    scan(&repo, &mut source, None, runtime, false)?;
    assert_eq!(source.calls, before + 3);
    for (age_ms, calls) in [(DAY_MS - 60_000, 3), (DAY_MS, 4), (0, 4)] {
        let mut saved: serde_json::Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
        saved["scanned_ms"] = json!(symbiote_engine::now_ms()? - age_ms);
        fs::write(&file, saved.to_string())?;
        scan(&repo, &mut source, None, runtime, false)?;
        assert_eq!(source.calls, before + calls, "asked again after {age_ms}");
    }
    Ok(())
}

fn interrupted(repo: &Repo, source: &mut Local, review: &mut Reviewer) -> Result<()> {
    let file = repo.state_dir.join("advisories.json");
    let before = fixture_bytes(&file)?;
    source.fail = true;
    assert!(scan(repo, source, None, None, true).is_err());
    assert_eq!(fixture_bytes(&file)?, before);
    source.fail = false;
    review.incomplete = true;
    assert!(scan(repo, source, Some(review), None, true).is_err());
    assert_eq!(fixture_bytes(&file)?, before);
    assert_eq!(review.calls, 4);
    assert_eq!(source.calls, 3);
    Ok(())
}

fn commit_lock(repo: &Repo, version: &str) -> Result<()> {
    let body = format!("[[package]]\nname = \"example\"\nversion = \"{version}\"\n");
    fs::write(repo.root.join("uv.lock"), body)?;
    repo.git(&["add", "-f", "--", "uv.lock"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "lock"])?;
    Ok(())
}

type Hole = (&'static str, &'static str, &'static str, [&'static str; 2]);

struct Known(&'static [Hole]);

impl AdvisorySource for Known {
    fn name(&self) -> &'static str {
        "known"
    }

    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
        assert!(!packages.is_empty());
        let mut records = vec![];
        for package in packages {
            let mut entries = vec![];
            for (id, name, from, [end, at]) in self.0 {
                let events = json!([{"introduced": from}, { *end: at }]);
                let named = json!({"ecosystem": "npm", "name": name});
                let ranges = json!([{"type": "SEMVER", "events": events}]);
                let report = json!({"id": id, "affected": [{"package": named,
                    "ranges": ranges}]});
                let report: Report = serde_json::from_value(report)?;
                let held = order("npm", &package.version, at);
                let is_under = held.is_lt() || *end == "last_affected" && held.is_eq();
                let is_hit = *name == package.name
                    && order("npm", &package.version, from).is_ge()
                    && is_under;
                entries.extend(report.about(package).filter(|_| is_hit));
            }
            records.extend(classify(package, entries));
        }
        Ok(records)
    }
}

const LOCK: &str = r#"{
  "lockfileVersion": 1,
  "workspaces": {
    "": { "name": "root", "devDependencies": { "left": "1.0.0", }, },
    "packages/a": { "name": "a", "dependencies": { "zod": "^4.0.0", }, },
    "packages/b": { "name": "b", "dependencies": { "zod": "^3.0.0", "gone": "1.0.0", }, },
  },
  "packages": {
    "a": ["a@workspace:packages/a"],
    "b": ["b@workspace:packages/b"],
    "left": ["left@1.0.0", "", {}, "sha512-a, }"],
    "deep": ["deep@2.0.0", "", {}, "sha512-b"],
    "zod": ["zod@4.3.6", "", {}, "sha512-c"],
    "b/zod": ["zod@3.0.0", "", {}, "sha512-d"],
  },
}
"#;

fn workspace(root: &Path) -> Result<Repo> {
    let repo = empty_repo(root)?;
    for (folder, manifest) in [
        ("", r#"{"devDependencies":{"left":"1.0.0"}}"#),
        ("packages/a", r#"{"dependencies":{"zod":"^4.0.0"}}"#),
        (
            "packages/b",
            r#"{"dependencies":{"zod":"^3.0.0","gone":"2.0.0"}}"#,
        ),
    ] {
        fs::create_dir_all(root.join(folder))?;
        fs::write(root.join(folder).join("package.json"), manifest)?;
    }
    fs::write(root.join("bun.lock"), LOCK)?;
    commit(&repo)?;
    Ok(repo)
}

fn commit(repo: &Repo) -> Result<()> {
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "change"])?;
    Ok(())
}

fn item(ledger: &symbiote_engine::advisory::AdvisoryLedger, id: &str) -> Result<Value> {
    let found = ledger.items.iter().find(|item| item.id == id);
    Ok(serde_json::to_value(found.context("a hole is missing")?)?)
}

pub(super) fn holes() -> Result<()> {
    let dir = tempdir()?;
    let repo = workspace(dir.path())?;
    let mut source = Known(&[
        ("GHSA-zod", "zod", "4.0.0", ["fixed", "4.6.6"]),
        ("GHSA-old", "zod", "0", ["fixed", "3.1.0"]),
        ("GHSA-open", "zod", "3.0.0", ["last_affected", "3.2.0"]),
        ("GHSA-deep", "deep", "0", ["fixed", "2.0.1"]),
        ("GHSA-left", "left", "0", ["fixed", "1.0.1"]),
        ("GHSA-more", "left", "0", ["fixed", "1.0.2"]),
    ]);
    let found = scan(&repo, &mut source, None, None, false)?;
    let zod = item(&found, "GHSA-zod")?;
    assert_eq!(
        zod,
        json!({"id": "GHSA-zod", "ecosystem": "npm", "package": "zod",
            "version": "4.3.6", "severity": "medium", "summary": "",
            "fixed": "4.6.6", "cure": "4.6.6", "direct": [{"lockfile": "bun.lock",
            "manifest": "packages/a/package.json", "section": "dependencies",
            "requirement": "^4.0.0"}]})
    );
    let old = item(&found, "GHSA-old")?;
    assert_eq!(old["direct"][0]["manifest"], "packages/b/package.json");
    assert_eq!(old["fixed"], "3.1.0");
    assert_eq!(old["cure"], Value::Null, "cured a hole that has no fix");
    assert_eq!(item(&found, "GHSA-deep")?["direct"], Value::Null);
    let left = item(&found, "GHSA-left")?;
    assert_eq!(left["direct"][0]["section"], "devDependencies");
    assert_eq!(
        (&left["fixed"], &left["cure"]),
        (&json!("1.0.1"), &json!("1.0.2"))
    );
    older(&repo, &mut source, &found)?;
    moved(&repo, &mut source, &found)?;
    daily()
}

fn older(
    repo: &Repo,
    source: &mut Known,
    found: &symbiote_engine::advisory::AdvisoryLedger,
) -> Result<()> {
    let file = repo.state_dir.join("advisories.json");
    let mut saved: Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
    let items = saved["items"].as_array_mut().context("no items")?;
    for item in items {
        let item = item.as_object_mut().context("no item")?;
        item.remove("cure");
        item.remove("direct");
    }
    fs::write(&file, saved.to_string())?;
    let read = scan(repo, source, None, None, false)?;
    assert_eq!(read.scanned_ms, found.scanned_ms, "asked again");
    assert!(read.items.iter().all(|item| item.direct.is_empty()));
    Ok(())
}

fn moved(
    repo: &Repo,
    source: &mut Known,
    found: &symbiote_engine::advisory::AdvisoryLedger,
) -> Result<()> {
    let manifest = repo.root.join("packages/a/package.json");
    fs::write(&manifest, r#"{"dependencies":{"zod":"^4.6.0"}}"#)?;
    commit(repo)?;
    let stale = scan(repo, source, None, None, false)?;
    assert_ne!(stale.lock_hash, found.lock_hash);
    let zod = item(&stale, "GHSA-zod")?;
    assert_eq!(zod["direct"], Value::Null, "named from a stale lockfile");
    Ok(())
}

const POLL: Duration = Duration::from_millis(5);
const POLLS_MAX: usize = 4000;

pub(super) enum Feed {
    Silent,
    Answers(Arc<AtomicUsize>),
    Fails(Arc<AtomicUsize>),
    Hangs(Arc<AtomicUsize>, Receiver<()>),
}

impl AdvisorySource for Feed {
    fn name(&self) -> &'static str {
        "remote"
    }

    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
        match self {
            Self::Silent => Ok(vec![]),
            Self::Answers(asked) => {
                asked.fetch_add(1, Ordering::SeqCst);
                Known(&[("GHSA-zod", "zod", "4.0.0", ["fixed", "4.6.6"])]).fetch(packages)
            }
            Self::Fails(asked) => {
                asked.fetch_add(1, Ordering::SeqCst);
                bail!("unreachable")
            }
            Self::Hangs(asked, release) => {
                asked.fetch_add(1, Ordering::SeqCst);
                let _ = release.recv_timeout(POLL * POLLS_MAX as u32);
                Ok(vec![])
            }
        }
    }
}

struct Daily<'a> {
    repo: &'a Repo,
    look: Look,
    asked: Arc<AtomicUsize>,
}

impl Daily<'_> {
    fn turn(&mut self, at_ms: u64, source: fn(Arc<AtomicUsize>) -> Feed) -> Result<usize> {
        for _ in 0..POLLS_MAX {
            let asked = self.asked.clone();
            self.look.turn(self.repo, || source(asked), at_ms)?;
            if !self.look.is_looking() {
                return Ok(self.asked.load(Ordering::SeqCst));
            }
            std::thread::sleep(POLL);
        }
        bail!("the look never ended")
    }

    fn saved(&self) -> Result<Value> {
        let file = self.repo.state_dir.join("advisories.json");
        Ok(serde_json::from_slice(&fixture_bytes(file)?)?)
    }
}

fn daily() -> Result<()> {
    let dir = tempdir()?;
    let repo = workspace(dir.path())?;
    let mut daily = Daily {
        repo: &repo,
        look: Look::default(),
        asked: Arc::default(),
    };
    let first_ms = symbiote_engine::now_ms()?;
    assert_eq!(daily.turn(first_ms, Feed::Answers)?, 1);
    assert_eq!(daily.saved()?["scanned_ms"], first_ms);
    assert_eq!(daily.saved()?["items"][0]["cure"], "4.6.6");
    for later_ms in [LOOK_AGAIN_MS, LOOK_RETRY_MS, DAY_MS - 1] {
        assert_eq!(daily.turn(first_ms + later_ms, Feed::Answers)?, 1);
    }
    daily.look = Look::default();
    assert_eq!(daily.turn(first_ms + LOOK_AGAIN_MS, Feed::Answers)?, 1);
    let next_ms = first_ms + DAY_MS + LOOK_AGAIN_MS;
    assert_eq!(daily.turn(next_ms, Feed::Answers)?, 2);
    assert_eq!(daily.saved()?["scanned_ms"], next_ms);
    fs::write(
        repo.root.join("bun.lock"),
        LOCK.replace("zod@4.3.6", "zod@4.6.6"),
    )?;
    commit(&repo)?;
    let changed_ms = next_ms + LOOK_AGAIN_MS;
    assert_eq!(daily.turn(changed_ms, Feed::Answers)?, 3);
    assert_eq!(daily.saved()?["items"], json!([]));
    failed(&mut daily, changed_ms + LOOK_AGAIN_MS)?;
    stopped(&repo)
}

fn failed(daily: &mut Daily<'_>, at_ms: u64) -> Result<()> {
    fs::write(daily.repo.root.join("bun.lock"), LOCK)?;
    commit(daily.repo)?;
    let kept = daily.saved()?;
    assert!(daily.turn(at_ms, Feed::Fails).is_err());
    assert_eq!(daily.saved()?, kept, "lost the last complete report");
    let asked = daily.turn(at_ms + LOOK_RETRY_MS - 1, Feed::Answers)?;
    assert_eq!(asked, 4, "did not wait");
    assert_eq!(daily.turn(at_ms + LOOK_RETRY_MS, Feed::Answers)?, 5);
    assert_eq!(daily.saved()?["items"][0]["package"], "zod");
    Ok(())
}

fn stopped(repo: &Repo) -> Result<()> {
    fs::write(
        repo.root.join("bun.lock"),
        LOCK.replace("zod@4.3.6", "zod@4.3.7"),
    )?;
    commit(repo)?;
    let file = repo.state_dir.join("advisories.json");
    let kept = fixture_bytes(&file)?;
    let asked = Arc::new(AtomicUsize::new(0));
    let (is_ready, is_over) = (AtomicBool::new(false), AtomicBool::new(false));
    let (release, held) = sync_channel(1);
    let held = Cell::new(Some(held));
    std::thread::scope(|scope| {
        let (asked, is_ready, is_over) = (&asked, &is_ready, &is_over);
        let looking = scope.spawn(move || {
            let source = || match held.take() {
                Some(held) => Feed::Hangs(asked.clone(), held),
                None => Feed::Silent,
            };
            let is_ready = || is_ready.load(Ordering::SeqCst);
            look_out(repo, source, is_ready, || is_over.load(Ordering::SeqCst));
        });
        std::thread::sleep(POLL * 50);
        assert_eq!(asked.load(Ordering::SeqCst), 0, "looked before the sync");
        is_ready.store(true, Ordering::SeqCst);
        let is_asked = || asked.load(Ordering::SeqCst) == 1;
        let was_asked = waited(is_asked);
        is_over.store(true, Ordering::SeqCst);
        let was_over = waited(|| looking.is_finished());
        release.send(()).context("the look did not hang")?;
        was_asked.context("never looked")?;
        was_over.context("a look delayed the stop")
    })?;
    assert_eq!(fixture_bytes(&file)?, kept);
    Ok(())
}

fn waited(is_done: impl Fn() -> bool) -> Result<()> {
    for _ in 0..POLLS_MAX / 4 {
        if is_done() {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
    bail!("waited too long")
}
