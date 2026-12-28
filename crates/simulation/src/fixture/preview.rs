use super::*;
mod sealed;
pub(super) use sealed::replay as sealing;
use symbiote_core::advisory::{AdvisoryRecord, LockedPackage, classify, order};
use symbiote_core::line::Kind;
use symbiote_engine::advisory::{AdvisorySource, Due, Report, Resolved, due, record};
use symbiote_engine::line::Row;
use symbiote_engine::now_ms;
use symbiote_engine::process::Ran;
use symbiote_providers::sandbox::Local;
use symbiote_providers::update::resolve;

static REGISTRY: Registry = Registry;
const NPM: &str = "https://registry.npmjs.org";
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
            let has_patch = folder.join("patches/left@1.0.0.patch").is_file();
            assert_eq!(has_patch, variant == "beside", "resolved without its patch");
            let asked = String::from_utf8(input)?;
            assert!(asked.contains(NPM), "not asked of the default registry");
            return Ok(resolved(&variant, &lock));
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

fn resolved(variant: &Value, lock: &str) -> Ran {
    let held = match variant.as_str() {
        Some("foreign") => "https://elsewhere",
        _ => NPM,
    };
    let tarball = format!("{held}/zod/-/zod-4.6.6.tgz");
    let published = match variant.as_str() {
        Some("young") => "2999-01-01T00:00:00Z",
        _ => "2026-01-01T00:00:00Z",
    };
    let moved = lock
        .replacen(r#""zod@4.3.6", """#, r#""zod@4.6.6", """#, 1)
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
        _ => moved,
    };
    let release = json!({"integrity": "sha512-new", "tarball": tarball,
        "published": published});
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

const PATCHED: &str = r#""patchedDependencies":{"left@1.0.0":"patches/left@1.0.0.patch"},"#;

fn beside(root: &Path) -> Result<()> {
    assert!(root.is_dir());
    for folder in ["packages/b", "patches"] {
        fs::create_dir_all(root.join(folder))?;
    }
    fs::write(root.join("packages/b/package.json"), r#"{"name":"b"}"#)?;
    fs::write(root.join("patches/left@1.0.0.patch"), "--- a\n+++ b\n")?;
    Ok(())
}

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
        beside(root)?;
        workspaces += r#","packages/b":{"name":"b"}"#;
    }
    if is_nested {
        fs::create_dir_all(root.join(folder))?;
        let manifest = format!(r#"{{"name":"a",{declared}}}"#);
        fs::write(root.join(folder).join("package.json"), manifest)?;
        workspaces += &format!(r#","{folder}":{{"name":"a",{declared}}}"#);
    }
    let source = match variant {
        "mirrored" => "http://mirror.local/zod-4.3.6.tgz",
        _ => "",
    };
    let packages = format!(
        "\n\"{name}\": [\"zod@4.3.6\", \"{source}\", {{}}, \"sha512-old\"],\n\
        \"left\": [\"left@1.0.0\", \"\", {{}}, \"sha512-left\"],\n\
        \"b/zod\": [\"zod@4.6.6\", \"\", {{}}, \"sha512-held\"]\n"
    );
    let patched = if variant == "beside" { PATCHED } else { "" };
    let count = if variant == "big" { 16_000 } else { 0 };
    let padding = (0..count).map(|at| {
        let filler = "f".repeat(64);
        format!(",\"p{at}\": [\"p{at}@1.0.0\", \"\", {{}}, \"sha512-{filler}\"]\n")
    });
    let packages = packages + &String::from_iter(padding);
    let lock = format!(
        r#"{{"lockfileVersion":1,"trustedDependencies":["left"],"workspaces":{{{workspaces}}},
        {patched}"packages":{{{packages}}}}}"#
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
    if variant == "mixed" {
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"mixed\"\n")?;
        for at in 0..8 {
            fs::write(root.join(format!("part{at}.rs")), "pub fn part() {}\n")?;
        }
    }
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "project"])?;
    Ok(repo)
}

fn looked(repo: &Repo, holes: &[Hole]) -> Result<Vec<Row>> {
    let cache = repo.state_dir.join("advisory-ledger.json");
    if cache.try_exists()? {
        fs::remove_file(cache)?;
    }
    again(repo, holes)
}

fn again(repo: &Repo, holes: &[Hole]) -> Result<Vec<Row>> {
    looked_as(repo, holes, None)
}

fn looked_as(repo: &Repo, holes: &[Hole], run: Option<Runtime>) -> Result<Vec<Row>> {
    let mut source = Known(holes.to_vec());
    let check = || Ok(());
    if let Due::Now(wanted) = due(repo, ("known", run), now_ms()?, &check)? {
        let records = source.fetch(wanted.packages())?;
        let is_kept = record(repo, ("known", run), (wanted, records), now_ms()?, &check)?;
        assert!(is_kept, "the look was overtaken");
    }
    let mut rows = repo.rows(Some(Kind::Bug), None)?;
    rows.retain(|row| row.outcome.is_none());
    assert!(rows.len() <= 1, "more than one row for one package");
    Ok(rows)
}

fn tried(repo: &Repo, holes: &[Hole]) -> Result<Resolved> {
    let rows = looked(repo, &[CURED])?;
    let row = rows.first().context("no row")?;
    let update = row.bug()?.update.clone().context("no update")?;
    let base = repo.base()?;
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    let mut source = Known(holes.to_vec());
    let mut sandbox = Local(&REGISTRY);
    let asked = (&base, &*update);
    resolve(&mut sandbox, &snapshot, asked, &mut source)?.map_err(anyhow::Error::msg)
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
    let with = |variant| Case { variant, ..PLAIN };
    let dir = tempdir()?;
    let done = tried(&project(dir.path(), with("beside"))?, &[CURED])?;
    assert_eq!(done.change.update.to, "4.6.6");
    let beyond = "beyond this package's own entry";
    for (variant, why) in [
        ("unpublished", "no version matching"),
        ("unmoved", beyond),
        ("churn", beyond),
        ("integrity", beyond),
        ("dropped", beyond),
        ("longer", beyond),
        ("grown", beyond),
        ("swapped", beyond),
        ("foreign", "not the published release"),
    ] {
        refused(with(variant), &[CURED], why)?;
    }
    let later = ("GHSA-new", "4.6.0", "4.7.0");
    refused(PLAIN, &[CURED, later], "brings in GHSA-new")?;
    refused(PLAIN, &[], "no advisory names zod 4.3.6 any more")?;
    unsuitable()
}

fn unsuitable() -> Result<()> {
    let nested = Case {
        folder: "packages/a",
        ..PLAIN
    };
    let named = |name, requirement| Case {
        name,
        requirement,
        ..PLAIN
    };
    for (case, fixed) in [
        (PLAIN, "5.0.0"),
        (PLAIN, "4.6.6-rc.1"),
        (named("zod", "^4.0.0"), "4.6.6"),
        (named("z", "npm:zod@4.3.6"), "4.6.6"),
        (nested, "4.6.6"),
        (
            Case {
                variant: "mirrored",
                ..PLAIN
            },
            "4.6.6",
        ),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), case)?;
        let rows = looked(&repo, &[("GHSA-zod", "4.0.0", fixed)])?;
        assert!(rows.is_empty(), "listed {} {fixed}", case.requirement);
    }
    let dir = tempdir()?;
    let mixed = Case {
        variant: "mixed",
        ..PLAIN
    };
    let repo = project(dir.path(), mixed)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "filed for Bun unrun");
    assert_eq!(looked_as(&repo, &[CURED], Some(Runtime::Bun))?.len(), 1);
    assert!(looked(&repo, &[CURED])?.is_empty(), "left a row unrun");
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let shut = r#"{"exclude":["bun.lock"]}"#;
    let policy = repo.state_dir.join("policy.json");
    fs::create_dir_all(&repo.state_dir)?;
    fs::write(&policy, shut)?;
    assert!(
        looked(&repo, &[CURED])?.is_empty(),
        "listed past the policy"
    );
    fs::remove_file(&policy)?;
    let rows = again(&repo, &[CURED])?;
    let update = rows[0].bug()?.update.clone().context("no update")?;
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    fs::write(&policy, shut)?;
    let error = snapshot.resolution(&repo.base()?, &update).err();
    let error = error.context("took a file the policy shuts out")?;
    assert!(format!("{error:#}").contains("shuts"), "{error:#}");
    Ok(())
}
