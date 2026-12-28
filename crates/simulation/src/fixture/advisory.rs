use super::*;
use symbiote_core::pace::DAY_MS;
use symbiote_core::{
    Severity,
    advisory::{AdvisoryRecord, LockedPackage},
};
use symbiote_engine::advisory::{AdvisorySource, Reachability, Verdict, scan};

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
