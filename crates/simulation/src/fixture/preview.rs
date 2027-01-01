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
            if let ["publish", draft, _] = args {
                make_room(draft)?;
            }
            return FOLDERS.call(args, input, kept, secs);
        };
        let folder = FOLDERS.project(name);
        let manifest = fixture_text(folder.join("package.json"))?;
        let data: Value = serde_json::from_str(&manifest)?;
        let variant = &data["name"];
        let lock = fixture_text(folder.join("bun.lock"))?;
        if command.ends_with(".symbiote-resolve.py") {
            assert!(!folder.join("clamp.ts").exists(), "resolved beside code");
            let has_workspace = folder.join("packages/b/package.json").is_file();
            assert_eq!(has_workspace, variant == "beside");
            let has_patch = folder.join("patches/left@1.0.0.patch").is_file();
            let is_patched = variant == "beside" || variant == "patched";
            assert_eq!(has_patch, is_patched, "resolved without its patch");
            let asked = String::from_utf8(input)?;
            assert!(asked.contains(NPM), "not asked of the default registry");
            let age = symbiote_engine::advisory::RELEASE_AGE_SECS;
            assert!(asked.contains(&format!("--minimum-release-age={age}")));
            assert!(asked.contains("--minimum-release-age-excludes=zod"));
            return Ok(resolved(&data, [&manifest, &lock]));
        }
        let script = String::from_utf8(input)?;
        let is_own = variant == "own-setup";
        let is_update = script.contains(r#"\"prepare\":true"#);
        let due = usize::from(!is_own) + usize::from(is_update);
        assert_eq!(script.matches("--frozen-lockfile").count(), due);
        if is_own {
            let mut here = args.to_vec();
            here[2] = "off";
            let install = r#"\"sh\",\"-c\",\"grep -q 4.6.6 package.json && test -f generated\""#;
            let script = script.replace(r#"\"bun\",\"install\""#, install);
            let ran = FOLDERS.call(&here, script.into_bytes(), kept, secs)?;
            assert_eq!(ran.code, 0, "{}", String::from_utf8_lossy(&ran.head));
        }
        let lock: Value = serde_json::from_str(&lock)?;
        for (key, entry) in lock["packages"].as_object().context("no packages")? {
            let spec = entry[0].as_str().context("no spec")?;
            if let Some(version) = spec.strip_prefix("zod@") {
                let version = if variant == "stale" { "4.3.6" } else { version };
                let into = folder
                    .join("node_modules")
                    .join(key.replace('/', "/node_modules/"));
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

fn make_room(draft: &str) -> Result<()> {
    let named = |copy: &str| fixture_text(FOLDERS.project(copy).join("package.json"));
    let own = named(draft)?;
    if own.contains(r#""name":"crowded""#) {
        let names = FOLDERS.names()?;
        for base in names.iter().filter(|name| name.starts_with("base-")) {
            if named(base).is_ok_and(|text| text.contains(r#""name":"crowded""#)) {
                let project = FOLDERS.project(base);
                fs::remove_dir_all(project.ancestors().nth(2).context("no base")?)?;
            }
        }
    }
    Ok(())
}

const OPENING: &str = r#""overrides":{"#;
const PACKAGES: &str = r#""packages""#;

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

fn resolved(data: &Value, [manifest, lock]: [&str; 2]) -> Ran {
    let variant = &data["name"];
    let held = match variant.as_str() {
        Some("foreign") => "https://elsewhere",
        _ => NPM,
    };
    let tarball = format!("{held}/zod/-/zod-4.6.6.tgz");
    let published = match variant.as_str() {
        Some("young") => "2999-01-01T00:00:00Z",
        Some("recent") => data["published"].as_str().expect("a recent release"),
        _ => "2026-01-01T00:00:00Z",
    };
    let moved = lock
        .replacen(r#""zod@4.3.6", """#, r#""zod@4.6.6", """#, 1)
        .replace(r#""zod":"4.3.6""#, r#""zod":"4.6.6""#)
        .replace("sha512-old", "sha512-new");
    assert_ne!(moved, lock);
    assert!(!variant.is_null());
    let forced = format!(r#""overrides":{{"zod":"4.6.6"}},{PACKAGES}"#);
    let text = match variant.as_str() {
        Some("unpublished") => return said(1, "no version matching 4.6.6".into()),
        Some("unmoved") => lock.into(),
        Some("apart") => lock.into(),
        Some(held) if held.starts_with("held") && !manifest.contains(r#""zod": "4.6.6""#) => {
            lock.into()
        }
        Some("held-other") => moved.replacen(OPENING, &format!("{OPENING}\"zod\":\"4.6.6\","), 1),
        Some("doubled") => lock
            .replace(r#""a/zod": ["zod@4.3.6", "", {}, "sha512-old"],"#, "")
            .replace(r#""zod":"4.3.6""#, r#""zod":"4.6.6""#),
        Some("held" | "held-empty") => moved.replacen(PACKAGES, &forced, 1),
        Some("along" | "recent-along") => moved
            .replace("left@1.0.0", "left@1.1.0")
            .replace("sha512-left", "sha512-moved"),
        Some("churn") => moved.replace("left@1.0.0", "left@1.1.0"),
        Some("integrity") => moved.replace("sha512-left", "sha512-swapped"),
        Some("swapped") => moved.replace("sha512-new", "sha512-other"),
        Some("dropped") => moved.replace(r#""trustedDependencies":["left"],"#, ""),
        Some("longer") => moved.replace(r#""sha512-new""#, r#""sha512-new", "more""#),
        Some("grown") => moved.replace(r#"{}, "sha512-new""#, r#"{"bin":"z"}, "sha512-new""#),
        _ => moved,
    };
    let release =
        |integrity| json!({"integrity": integrity, "tarball": tarball, "published": published});
    let mut releases = json!({"zod@4.6.6": release("sha512-new")});
    if variant == "along" || variant == "recent-along" {
        releases["left@1.1.0"] = release("sha512-moved");
        if variant == "recent-along" {
            releases["left@1.1.0"]["published"] = data["published"].clone();
        }
    }
    said(0, format!("{releases}\n{text}"))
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
                let is_open = *fixed == UNFIXED;
                let end = json!({"fixed": fixed});
                let events = Vec::from_iter(
                    [json!({"introduced": from})]
                        .into_iter()
                        .chain((!is_open).then_some(end)),
                );
                let ranges = json!([{"type": "SEMVER", "events": events}]);
                let report = json!({"id": id, "database_specific": {"severity": "high"},
                    "affected": [{"package": named,
                    "ranges": ranges}]});
                let report: Report = serde_json::from_value(report)?;
                let is_hit = order("npm", &package.version, from).is_ge()
                    && (is_open || order("npm", &package.version, fixed).is_lt());
                entries.extend(report.about(package).filter(|_| is_hit));
            }
            records.extend(classify(package, entries));
        }
        assert!(records.len() <= packages.len() * self.0.len());
        assert!(records.iter().all(|record| record.direct.is_empty()));
        Ok(records)
    }
}

const UNFIXED: &str = "never";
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

fn mixed(root: &Path) -> Result<()> {
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"mixed\"\n")?;
    for at in 0..8 {
        fs::write(root.join(format!("part{at}.rs")), "pub fn part() {}\n")?;
    }
    Ok(())
}

fn beyond(variant: &str) -> (&str, String) {
    let forced = r#","overrides":{"zod":"4.3.6"}"#;
    let other = r#","overrides":{"left":"1.0.0"}"#;
    assert!(!variant.is_empty());
    assert!(forced.contains("zod"));
    match variant {
        "beside" => ("", PATCHED.into()),
        "patched" => ("", PATCHED.replace("left@1.0.0\":", "zod@4.3.6\":")),
        "forced" => (forced, format!("{},", &forced[1..])),
        "held-empty" => (r#","overrides":{}"#, String::new()),
        "held-other" => (other, format!("{},", &other[1..])),
        _ => ("", String::new()),
    }
}

fn moved(case: Case) -> String {
    let at = [case.folder, "."][usize::from(case.folder.is_empty())];
    let spoil = match case.variant {
        "rewrites" => "await Bun.write('bun.lock', 'spoiled')\n  ",
        _ => "",
    };
    let Case { name, tested, .. } = case;
    assert!(!name.is_empty());
    assert!(!tested.is_empty());
    format!(
        "import {{ expect, test }} from 'bun:test'\ntest('moved', async () => {{\n  \
        {spoil}const all = (await Bun.file('{at}/package.json').json()).dependencies\n  \
        expect(all['{name}'] ?? 'none').toBe('{tested}')\n}})\n"
    )
}

fn packages(variant: &str, name: &str) -> String {
    assert!(!name.is_empty());
    let source = match variant {
        "mirrored" => "http://mirror.local/zod-4.3.6.tgz",
        _ => "",
    };
    let is_forced = matches!(variant, "forced" | "doubled") || variant.starts_with("held");
    let (other, sum) = match variant {
        "strange" => ("4.6.6", "held"),
        _ if is_forced => ("4.6.6", "new"),
        _ => ("3.1.0", "held"),
    };
    let packages = format!(
        "\n\"{name}\": [\"zod@4.3.6\", \"{source}\", {{}}, \"sha512-old\"],\n\
        \"left\": [\"left@1.0.0\", \"\", {{}}, \"sha512-left\"],\n\
        \"b/zod\": [\"zod@{other}\", \"\", {{}}, \"sha512-{sum}\"]\n"
    );
    let packages = match variant {
        "twice" => packages.replace("zod@3.1.0", "zod@4.2.0"),
        "doubled" => packages
            .replace("\"zod\":", "\"a/zod\":")
            .replace("\"b/zod\":", "\"zod\":"),
        _ => packages,
    };
    let is_big = matches!(variant, "big" | "crowded");
    let count = if is_big { 16_000 } else { 0 };
    let padding = (0..count).map(|at| {
        let filler = "f".repeat(64);
        format!(",\"p{at}\": [\"p{at}@1.0.0\", \"\", {{}}, \"sha512-{filler}\"]\n")
    });
    packages + &String::from_iter(padding)
}

fn project(root: &Path, case: Case) -> Result<Repo> {
    let repo = empty_repo(root)?;
    let code = sample(Runtime::Bun);
    let Case {
        variant,
        folder,
        name,
        requirement,
        ..
    } = case;
    let declared = match variant {
        "indirect" | "held" | "held-empty" | "held-other" | "apart" => {
            r#""dependencies":{"left":"^1.0.0"}"#.into()
        }
        _ => format!(r#""dependencies":{{"{name}":"{requirement}"}}"#),
    };
    let (forced, extra) = beyond(variant);
    let is_nested = !folder.is_empty();
    let own = if is_nested { "" } else { &declared };
    let comma = if is_nested { "" } else { "," };
    let published = if variant.starts_with("recent") {
        let sql = "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-2 hours')";
        let time: String = repo
            .store()
            .change(|db| Ok(db.query_row(sql, [], |row| row.get(0))?))?;
        format!(r#","published":"{time}""#)
    } else {
        String::new()
    };
    let manifest = format!(r#"{{"name":"{variant}"{comma}{own}{forced}{published}}}"#);
    let mut workspaces = format!(r#""":{{"name":"{variant}"{comma}{own}}}"#);
    if matches!(variant, "beside" | "patched") {
        beside(root)?;
    }
    if variant == "beside" {
        workspaces += r#","packages/b":{"name":"b"}"#;
    }
    if is_nested {
        fs::create_dir_all(root.join(folder))?;
        let manifest = format!(r#"{{"name":"a",{declared}}}"#);
        fs::write(root.join(folder).join("package.json"), manifest)?;
        workspaces += &format!(r#","{folder}":{{"name":"a",{declared}}}"#);
    }
    let packages = packages(variant, name);
    let lock = format!(
        r#"{{"lockfileVersion":1,"trustedDependencies":["left"],"workspaces":{{{workspaces}}},
        {extra}"packages":{{{packages}}}}}"#
    );
    fs::write(root.join("package.json"), manifest)?;
    fs::write(root.join("bun.lock"), lock)?;
    fs::write(root.join(code.path), code.source)?;
    fs::write(root.join("moved.test.ts"), moved(case))?;
    if variant == "mixed" {
        mixed(root)?;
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
        assert!(is_kept.is_some(), "the look was overtaken");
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
    let mut sandbox = Local(&REGISTRY, || false);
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
    let dir = tempdir()?;
    tried(&project(dir.path(), with("grown"))?, &[CURED])?;
    let (beyond, foreign) = ("beyond its packages", "not the published release");
    for (variant, why) in [
        ("unpublished", "no version matching"),
        ("unmoved", "zod 4.3.6 is still needed"),
        ("apart", "force another major version"),
        ("patched", "a patched package would move"),
        ("churn", foreign),
        ("integrity", foreign),
        ("dropped", beyond),
        ("longer", foreign),
        ("swapped", foreign),
        ("strange", foreign),
        ("foreign", foreign),
    ] {
        refused(with(variant), &[CURED], why)?;
    }
    let later = ("GHSA-new", "4.6.0", "4.7.0");
    refused(PLAIN, &[CURED, later], "brings in GHSA-new")?;
    refused(PLAIN, &[], "no advisory names zod 4.3.6 any more")?;
    unsuitable()
}

fn unsuitable() -> Result<()> {
    let with = |variant| Case { variant, ..PLAIN };
    let named = |name, requirement| Case {
        name,
        requirement,
        ..PLAIN
    };
    let lives = [
        (PLAIN, "5.0.0"),
        (PLAIN, "4.6.6-rc.1"),
        (PLAIN, UNFIXED),
        (named("zod", "^4.0.0"), "5.0.0"),
        (named("z", "npm:zod@4.3.6"), "4.6.6"),
        (with("mirrored"), "4.6.6"),
    ];
    abreast(&lives, |&(case, fixed)| {
        let dir = tempdir()?;
        let repo = project(dir.path(), case)?;
        let rows = looked(&repo, &[("GHSA-zod", "4.0.0", fixed)])?;
        assert!(rows.is_empty(), "listed {} {fixed}", case.requirement);
        Ok(())
    })?;
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    fs::create_dir_all(repo.root.join("tool"))?;
    repo.git(&["mv", "bun.lock", "package.json", "tool"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "moved"])?;
    assert!(
        looked(&repo, &[CURED])?.is_empty(),
        "listed beside no lockfile"
    );
    let dir = tempdir()?;
    let repo = project(dir.path(), with("mixed"))?;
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
