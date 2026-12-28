use super::*;
mod sealed;
pub(super) use sealed::replay as sealing;
use symbiote_core::advisory::{AdvisoryRecord, LockedPackage, classify, order};
use symbiote_engine::advisory::{
    AdvisorySource, REGISTRY as REGISTRY_DEFAULT, Report, choose, scan,
};
use symbiote_engine::process::Ran;
use symbiote_providers::sandbox::Local;
use symbiote_providers::update::preview;

static REGISTRY: Registry = Registry;
const STARTED: &str = "symbiote:started\n";

struct Registry;

impl Machine for Registry {
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        let ["run", name, "on", .., command] = args else {
            return FOLDERS.call(args, input, kept, secs);
        };
        let folder = FOLDERS.project(name);
        let manifest = fixture_text(folder.join("package.json"))?;
        let variant = serde_json::from_str::<Value>(&manifest)?["name"].clone();
        let lock = fixture_text(folder.join("bun.lock"))?;
        if command.ends_with(".symbiote-resolve.py") {
            assert!(!folder.join("clamp.ts").exists(), "resolved beside code");
            let has_workspace = folder.join("packages/b/package.json").is_file();
            assert_eq!(has_workspace, variant == "beside");
            let asked = String::from_utf8(input)?;
            let mut registries = [REGISTRY_DEFAULT, HERE].into_iter();
            let registry = registries.find(|at| asked.contains(at));
            return Ok(resolved(&variant, &lock, registry.context("no registry")?));
        }
        let script = String::from_utf8(input)?;
        assert_eq!(script.matches("--frozen-lockfile").count(), 1);
        assert!(
            !script.contains("--production"),
            "ran the project's own setup"
        );
        let lock: Value = serde_json::from_str(&lock)?;
        for (key, entry) in lock["packages"].as_object().context("no packages")? {
            let spec = entry[0].as_str().context("no spec")?;
            if let Some(version) = spec.strip_prefix("zod@") {
                let version = if variant == "stale" { "4.3.6" } else { version };
                let into = folder.join("node_modules").join(key);
                fs::create_dir_all(&into)?;
                let name = if variant == "impostor" {
                    "other"
                } else {
                    "zod"
                };
                let installed = json!({"name": name, "version": version}).to_string();
                fs::write(into.join("package.json"), installed)?;
            }
        }
        Ok(said(0, String::new()))
    }
}

fn said(code: i32, text: String) -> Ran {
    let head = format!("{STARTED}{text}").into_bytes();
    assert!(head.starts_with(STARTED.as_bytes()));
    assert!(head.len() >= STARTED.len());
    Ran {
        code,
        size: head.len(),
        head,
        tail: vec![],
    }
}

fn resolved(variant: &Value, lock: &str, registry: &str) -> Ran {
    let held = match variant.as_str() {
        Some("foreign") => "https://elsewhere",
        _ => registry,
    };
    let tarball = format!("{held}/zod/-/zod-4.6.6.tgz");
    let source = match registry {
        REGISTRY_DEFAULT => "",
        _ => &tarball,
    };
    let moved = lock
        .replacen(
            r#""zod@4.3.6", """#,
            &format!(r#""zod@4.6.6", "{source}""#),
            1,
        )
        .replace(r#""zod":"4.3.6""#, r#""zod":"4.6.6""#)
        .replace("sha512-old", "sha512-new");
    assert_ne!(moved, lock);
    assert!(!variant.is_null());
    let text = match variant.as_str() {
        Some("unpublished") => return said(1, "no version matching 4.6.6".into()),
        Some("unmoved") => lock.into(),
        Some("churn") => moved.replace("left@1.0.0", "left@1.1.0"),
        Some("integrity") => moved.replace("sha512-left", "sha512-swapped"),
        Some("swapped") => moved.replace("sha512-new", "sha512-other"),
        Some("dropped") => moved.replace(r#""trustedDependencies":["left"],"#, ""),
        Some("longer") => moved.replace(r#""sha512-new""#, r#""sha512-new", "more""#),
        Some("grown") => moved.replace(r#"{}, "sha512-new""#, r#"{"bin":"z"}, "sha512-new""#),
        Some("elsewhere") => moved.replace("zod-4.6.6.tgz", "zod-4.6.7.tgz"),
        _ => moved,
    };
    let release = json!({"integrity": "sha512-new", "tarball": tarball,
        "published": "2026-01-01T00:00:00Z"});
    said(0, format!("{release}\n{text}"))
}

type Hole = (&'static str, &'static str, &'static str);

struct Known(Vec<Hole>);

impl AdvisorySource for Known {
    fn name(&self) -> &'static str {
        "known"
    }

    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>> {
        let mut records = vec![];
        for package in packages.iter().filter(|package| package.name == "zod") {
            let mut entries = vec![];
            for (id, from, fixed) in &self.0 {
                let named = json!({"ecosystem": "npm", "name": "zod"});
                let events = json!([{"introduced": from}, {"fixed": fixed}]);
                let ranges = json!([{"type": "SEMVER", "events": events}]);
                let report = json!({"id": id, "affected": [{"package": named,
                    "ranges": ranges}]});
                let report: Report = serde_json::from_value(report)?;
                let is_hit = order("npm", &package.version, from).is_ge()
                    && order("npm", &package.version, fixed).is_lt();
                entries.extend(report.about(package).filter(|_| is_hit));
            }
            records.extend(classify(package, entries));
        }
        assert!(records.len() <= packages.len() * self.0.len());
        assert!(records.iter().all(|record| record.direct.is_empty()));
        Ok(records)
    }
}

const CURED: Hole = ("GHSA-zod", "4.0.0", "4.6.6");

#[derive(Clone, Copy)]
struct Case {
    variant: &'static str,
    folder: &'static str,
    name: &'static str,
    requirement: &'static str,
    tested: &'static str,
}

const PLAIN: Case = Case {
    variant: "app",
    folder: "",
    name: "zod",
    requirement: "4.3.6",
    tested: "4.6.6",
};

fn project(root: &Path, case: Case) -> Result<Repo> {
    let repo = empty_repo(root)?;
    let code = sample(Runtime::Bun);
    let Case {
        variant,
        folder,
        name,
        requirement,
        tested,
    } = case;
    let declared = format!(r#""dependencies":{{"{name}":"{requirement}"}}"#);
    let is_nested = !folder.is_empty();
    let own = if is_nested { "" } else { &declared };
    let comma = if is_nested { "" } else { "," };
    let manifest = format!(r#"{{"name":"{variant}"{comma}{own}}}"#);
    let mut workspaces = format!(r#""":{{"name":"{variant}"{comma}{own}}}"#);
    let at = if is_nested { folder } else { "." };
    if variant == "beside" {
        fs::create_dir_all(root.join("packages/b"))?;
        fs::write(root.join("packages/b/package.json"), r#"{"name":"b"}"#)?;
        workspaces += r#","packages/b":{"name":"b"}"#;
    }
    if is_nested {
        fs::create_dir_all(root.join(folder))?;
        let manifest = format!(r#"{{"name":"a",{declared}}}"#);
        fs::write(root.join(folder).join("package.json"), manifest)?;
        workspaces += &format!(r#","{folder}":{{"name":"a",{declared}}}"#);
    }
    let packages = format!(
        "\n\"{name}\": [\"zod@4.3.6\", \"\", {{}}, \"sha512-old\"],\n\
        \"left\": [\"left@1.0.0\", \"\", {{}}, \"sha512-left\"],\n\
        \"b/zod\": [\"zod@4.6.6\", \"\", {{}}, \"sha512-held\"]\n"
    );
    let count = if variant == "big" { 16_000 } else { 0 };
    let padding = (0..count).map(|at| {
        let filler = "f".repeat(64);
        format!(",\"p{at}\": [\"p{at}@1.0.0\", \"\", {{}}, \"sha512-{filler}\"]\n")
    });
    let packages = packages + &String::from_iter(padding);
    let lock = format!(
        r#"{{"lockfileVersion":1,"trustedDependencies":["left"],"workspaces":{{{workspaces}}},
        "packages":{{{packages}}}}}"#
    );
    let spoil = match variant {
        "rewrites" => "await Bun.write('bun.lock', 'spoiled')\n  ",
        _ => "",
    };
    let test = format!(
        "import {{ expect, test }} from 'bun:test'\ntest('moved', async () => {{\n  \
        {spoil}const all = (await Bun.file('{at}/package.json').json()).dependencies\n  \
        expect(all['{name}']).toBe('{tested}')\n}})\n"
    );
    fs::write(root.join("package.json"), manifest)?;
    fs::write(root.join("bun.lock"), lock)?;
    fs::write(root.join(code.path), code.source)?;
    fs::write(root.join("moved.test.ts"), test)?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "project"])?;
    Ok(repo)
}

const HERE: &str = "http://registry.local";

fn tried(repo: &Repo, holes: &[Hole]) -> Result<Value> {
    tried_at(repo, holes, HERE)
}

fn tried_at(repo: &Repo, holes: &[Hole], registry: &str) -> Result<Value> {
    let mut source = Known(holes.to_vec());
    let ledger = scan(repo, &mut source, None, None, true)?;
    let mut sandbox = Local(&REGISTRY);
    preview(
        &mut sandbox,
        repo,
        (&ledger, "GHSA-zod", registry),
        &mut source,
    )
}

fn refused(case: Case, holes: &[Hole], why: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    let answer = tried(&repo, holes);
    let error = answer.err().with_context(|| format!("took {why}"))?;
    let error = format!("{error:#}");
    assert!(error.contains(why), "{why}: {error}");
    Ok(())
}

pub(super) fn replay() -> Result<()> {
    installed_anew()?;
    let with = |variant| Case { variant, ..PLAIN };
    for case in [with("beside"), with("own-setup")] {
        let dir = tempdir()?;
        let repo = project(dir.path(), case)?;
        if case.variant == "own-setup" {
            let own = r#"{"setup":[["bun","install","--production"]]}"#;
            fs::write(repo.root.join(".symbiote.json"), own)?;
            repo.git(&["add", "-f", "-A"])?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "setup"])?;
        }
        let done = tried(&repo, &[CURED])?;
        assert_eq!(done["update"]["to"], "4.6.6");
    }
    let dir = tempdir()?;
    let done = tried_at(&project(dir.path(), PLAIN)?, &[CURED], REGISTRY_DEFAULT)?;
    assert_eq!(done["verified"], true);
    let nested = Case {
        folder: "packages/a",
        ..with("nested")
    };
    refused(nested, &[CURED], "a manifest in a subfolder")?;
    let beyond = "beyond this package's own entry";
    let release = "not the published release";
    for (variant, why) in [
        ("unpublished", "no version matching"),
        ("unmoved", beyond),
        ("churn", beyond),
        ("integrity", beyond),
        ("dropped", beyond),
        ("longer", beyond),
        ("grown", beyond),
        ("swapped", beyond),
        ("elsewhere", beyond),
        ("foreign", release),
        ("stale", "does not pass the checks"),
        ("impostor", "does not pass the checks"),
    ] {
        refused(with(variant), &[CURED], why)?;
    }
    let broken = Case {
        tested: "4.3.6",
        ..with("broken")
    };
    refused(broken, &[CURED], "does not pass the checks")?;
    let later = ("GHSA-new", "4.6.0", "4.7.0");
    refused(PLAIN, &[CURED, later], "brings in GHSA-new")?;
    unsuitable()
}

fn installed_anew() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let base = repo.base()?;
    let inventory = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inventory, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    Local(&REGISTRY).prepare(&plan, &snapshot)?;
    let done = tried(&repo, &[CURED])?;
    assert_eq!(done["verified"], true);
    assert_eq!(done["update"]["from"], "4.3.6");
    assert_eq!(done["update"]["to"], "4.6.6");
    assert_eq!(repo.base()?, base);
    assert!(repo.clean()?, "the preview changed the project");
    assert!(repo.approvals()?.is_empty());
    Ok(())
}

fn unsuitable() -> Result<()> {
    let pinned = "not an exact version";
    for (name, requirement, fixed, why) in [
        ("zod", "4.3.6", "5.0.0", "compatible successor"),
        ("zod", "4.3.6", "4.6.6-rc.1", "compatible successor"),
        ("zod", "^4.0.0", "4.6.6", pinned),
        ("z", "npm:zod@4.3.6", "4.6.6", pinned),
    ] {
        let dir = tempdir()?;
        let case = Case {
            name,
            requirement,
            ..PLAIN
        };
        let repo = project(dir.path(), case)?;
        let holes = vec![("GHSA-zod", "4.0.0", fixed)];
        let ledger = scan(&repo, &mut Known(holes), None, None, true)?;
        let error = choose(&ledger, "GHSA-zod", HERE).err().context("chose")?;
        assert!(
            format!("{error:#}").contains(why),
            "{requirement}: {error:#}"
        );
    }
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let mut ledger = scan(&repo, &mut Known(vec![CURED]), None, None, true)?;
    ledger.items[0].direct[0].lockfile = "sub/bun.lock".into();
    let mut update = choose(&ledger, "GHSA-zod", HERE)?;
    let base = repo.base()?;
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    let error = snapshot.resolution(&base, &update).err();
    let error = error.context("took a nested lockfile")?;
    assert!(format!("{error:#}").contains("at the root"), "{error:#}");
    update.lockfile = "bun.lock".into();
    for address in ["ftp://x", "https://name@x", "https://x/"] {
        update.registry = address.into();
        assert!(snapshot.resolution(&base, &update).is_err());
    }
    update.registry = HERE.into();
    assert!(snapshot.resolution(&base, &update).is_ok());
    let shut = r#"{"exclude":["bun.lock"]}"#;
    fs::write(repo.state_dir.join("policy.json"), shut)?;
    let error = snapshot.resolution(&base, &update).err();
    let error = error.context("took a file the policy shuts out")?;
    assert!(format!("{error:#}").contains("shuts"), "{error:#}");
    Ok(())
}
