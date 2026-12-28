use anyhow::{Context, Result};
use serde_json::{Value, json};

pub(super) fn replay() -> Result<()> {
    advisory_sweep()?;
    symbol_sweep()?;
    credential_store_sweep()?;
    assert!(symbiote_core::model_family("glm-5.3") == "glm");
    assert!(symbiote_core::model_family("glm-5.3-flash") == "glm");
    assert!(symbiote_core::model_family("amazon/ergo") == "ergo");
    assert!(symbiote_core::model_family("deepseek/deepseek-v4.1-flash-1214") == "deepseek");
    assert!(symbiote_core::model_family("moonshotai/kimi-k3.1-pro") == "kimi");
    assert!(symbiote_core::model_family("thinkingmachines/inkling-2-mini") == "inkling");
    assert!(symbiote_core::model_family("qwen/qwen4-35b-a3b") == "qwen");
    assert!(
        symbiote_core::model_family("mimo-v2.6-flash") == "mimo",
        "model family mismatch"
    );
    additions();
    borders();
    no_tests();
    rewritten();

    Ok(())
}
fn additions() {
    let is_additive = symbiote_core::is_strictly_additive;
    let test = "it(() => {\n  a()\n})\n";
    assert!(is_additive("a\nb\n", "a\nb\nc\n"));
    assert!(is_additive("a\r\nb", "a\r\nb\r\nc"));
    assert!(is_additive(test, "it(() => {\n  a()\n  b()\n})\n"));
    assert!(is_additive(
        test,
        &format!("{test}\nit(() => {{\n  b()\n}})\n")
    ));
    for after in [
        test,
        "it(() => {\n  b()\n  return\n  a()\n})\n",
        "it(() => {\n  return\n  a()\n  b()\n})\n",
        "#[ignore]\nit(() => {\n  a()\n  b()\n})\n",
        "it(() => {\n  a() || b()\n})\n",
        "it(() => {\n  a()\n  b()\n",
        "it(() => {\n  b()\n})\n",
        "it(() => {\n",
    ] {
        assert!(!is_additive(test, after), "taken from a test: {after}");
    }
    assert!(!is_additive("a\nb", "a\nbc\nd"));
}
fn borders() {
    use symbiote_engine::test_text;
    for (source, name, text) in [
        (
            "def test_a():\n    a()\n\ndef b():\n    b()\n",
            "test_a",
            "def test_a():\n    a()",
        ),
        (
            "func TestA(t *T) {\n\ta()\n}\nfunc B() {\n}\n",
            "TestA",
            "func TestA(t *T) {\n\ta()\n}",
        ),
        (
            "g(() => {\n  it(\"a\", () => b())\n})\n",
            "a",
            "  it(\"a\", () => b())",
        ),
        (
            "g(() => {\nit('a', () => b())\n})\n",
            "a",
            "it('a', () => b())",
        ),
        (
            "g(() => {\n  it('a', () => {\n    is('b')\n  })\n\n  it('c', () => c())\n})\n",
            "a",
            "  it('a', () => {\n    is('b')\n  })",
        ),
        (
            "test('a', () => c());\ntest('b', () => c());\n",
            "a",
            "test('a', () => c());",
        ),
        (
            "test('a', ({\n  b,\n}) => {\n  c()\n})\n\nc()\n",
            "a",
            "test('a', ({\n  b,\n}) => {\n  c()\n})",
        ),
    ] {
        assert_eq!(test_text(source, name), Some(text));
    }
    for (source, name) in [
        ("test('a', () => c())\ntest('a', () => c())\n", "a"),
        ("test(\n  'old',\n  () => {\n    a()\n  },\n)\n", "old"),
        ("test('a', () => is('b'))\ntest('b', () => c())\n", "b"),
        ("test('a', () => {\n  b = `\n})\n`\n})\n", "a"),
        ("test('a', () => {\n  /*\n})\n*/\n  c()\n})\n", "a"),
        ("test('a', () => {\n  is(`\nb\n`)\n})\n", "a"),
        ("test('a', () => c())\n  test('b', () => c())\n", "a"),
        ("test('a', () => {\n  is(')')\n})\n", "a"),
        ("fn a()\nwhere\n    T: B,\n{\n}\n", "a"),
        ("def a():\n    is(\"\"\"\nb\n\"\"\")\n", "a"),
    ] {
        assert_eq!(test_text(source, name), None, "{name:?} in {source}");
    }
}

fn no_tests() {
    use symbiote_engine::test_text;
    let test = "test('a', () => {\n  b()\n})\n";
    assert!(test_text(test, "a").is_some());
    for (above, below) in [("b('a')\n", ""), ("", "// 'a'\n"), ("", test)] {
        let twice = format!("{above}{test}{below}");
        assert_eq!(test_text(&twice, "a"), None, "{twice}");
    }
    for (source, name) in [
        ("// test('a', () => c())\n", "a"),
        ("  # def test_a():\n    #     b()\n", "test_a"),
        ("const b = \"test('a', () => c())\"\n", "a"),
        ("describe('a', () => {\n  b()\n})\n", "a"),
        ("test.describe('a', () => {\n  b()\n})\n", "a"),
        ("each('a', () => {\n  b()\n})\n", "a"),
        ("const b = c('a', () => {\n  b()\n})\n", "a"),
        ("function a() {\n  b()\n}\n", "a"),
        ("fn a() {\n    b()\n}\n", "a"),
        ("#[cfg(test)]\nfn a() {\n    b()\n}\n", "a"),
        ("func a() {\n\tb()\n}\n", "a"),
        ("def a():\n    b()\n", "a"),
        ("for a in ['a']:\n    test(a)\n", "a"),
        ("test('a', () => c()); test('b', () => d())\n", "a"),
        ("test('a', () => c()); test('b', () => d())\n", "b"),
        ("test('a', () => c('(')); test('b', () => d(')'))\n", "a"),
        ("test('a', () => c()), test('b', () => d())\n", "a"),
        ("test('a', () => c()); d = {}\n", "a"),
        ("test('a', () => {\n  b()\n}); c()\n", "a"),
        (
            "test('a', () => {\n  b()\n}); test('c', () => {\n  d()\n})\n",
            "a",
        ),
        ("#[test]\nfn a() {} fn b() {}\n", "a"),
        ("/*\ntest('a', () => c())\n*/\n", "a"),
        ("/* b */ /*\ntest('a', () => c())\n*/ // */\n", "a"),
        ("const b = `\ntest('a', () => c())\n`\n", "a"),
        ("\"\"\"\ndef test_a():\n    b()\n\"\"\"\n", "test_a"),
    ] {
        assert_eq!(test_text(source, name), None, "{name:?} in {source}");
    }
    for source in [
        "#[test]\nfn a() {\n    b()\n}\n",
        "test \"a\" {\n    b();\n}\n",
    ] {
        assert!(test_text(source, "a").is_some(), "{source}");
    }
}

fn rewritten() {
    use symbiote_engine::{Overruled, keeps_tests, test_text};
    const OLD: &str = "test('old', () => {\n  a()\n\n  b()\n})";
    let [one, two] = ["one", "two"].map(|name| format!("test('{name}', () => {{\n  {name}()\n}})"));
    let source = format!("import {{ a }} from 'b' // c\n\n{one}\n\n{OLD}\n\n{two}\n");
    assert_eq!(test_text(&source, "old"), Some(OLD));
    for name in ["ol", ""] {
        assert_eq!(test_text(&source, name), None, "took {name:?}");
    }
    let test = |path: &str| Overruled {
        path: path.into(),
        name: "old".into(),
        text: OLD.into(),
    };
    let new = "test('old', () => {\n  c()\n})";
    let keeps =
        |path, before: &str, after: &str| keeps_tests("a", (before, after), &[test(path)], true);
    let rewritten = source.replace(OLD, new);
    let longer = format!("{rewritten}\ntest('new', () => d())\n");
    assert!(keeps("a", &source, &rewritten) && keeps("a", &source, &longer));
    assert!(!keeps("b", &source, &rewritten), "a name in another file");
    let since = source.replace("  a()", "  a(1)");
    assert!(
        !keeps("a", &since, &rewritten),
        "another text than the one read"
    );
    for (kept, lost) in [
        ("  one()", "  1"),
        ("  two()", "  2"),
        (new, ""),
        ("'old'", "'o'"),
    ] {
        let after = rewritten.replace(kept, lost);
        assert_ne!(after, rewritten);
        assert!(!keeps("a", &source, &after), "lost {kept}");
    }
    let keeps = |after: &str| keeps_tests("a", (&source, after), &[test("a")], false);
    assert!(keeps(&rewritten));
    let own = source.find(OLD).map_or(0..0, |at| at + 1..at + new.len());
    for (at, _) in rewritten.char_indices().filter(|(at, _)| !own.contains(at)) {
        for byte in ["x", " ", "\n", "}"] {
            let more = [&rewritten[..at], byte, &rewritten[at..]].concat();
            assert!(!keeps(&more), "took {byte:?} at {at}");
        }
    }
    let beside = format!("{new}\ntest('new', () => d())");
    let gone = source.replace(OLD, "");
    for after in [longer, rewritten.replace(new, &beside), gone] {
        assert!(!keeps(&after), "took {after}");
    }
}
fn advisory_sweep() -> Result<()> {
    use symbiote_engine::lockfiles::{
        parse_bun_lock, parse_cargo_lock, parse_go_sum, parse_uv_lock,
    };
    let bun = parse_bun_lock(
        "  \"@scope/pkg\": [\"@scope/pkg@1.2.3\", \"\", {}, \
            \"sha512-x\"],\n  \"foo\": [\"foo@0.9.1\", \"\", {}, \
            \"sha512-y\"],\n",
    );
    assert!(bun.len() == 2);
    assert!(bun[0].ecosystem == "npm");
    assert!(bun[0].name == "@scope/pkg");
    assert!(
        bun[0].version == "1.2.3",
        "bun.lock parse mismatch: {bun:?}"
    );
    let cargo = parse_cargo_lock("[[package]]\nname = \"serde\"\nversion = \"1.0.210\"\n");
    assert!(cargo.len() == 1);
    assert!(cargo[0].ecosystem == "crates.io");
    assert!(
        cargo[0].name == "serde",
        "Cargo.lock parse mismatch: {cargo:?}"
    );
    let go =
        parse_go_sum("golang.org/x/net v0.29.0 h1:abc\ngolang.org/x/net v0.29.0/go.mod h1:def\n");
    assert!(go.len() == 1);
    assert!(go[0].ecosystem == "Go");
    assert!(go[0].version == "0.29.0", "go.sum parse mismatch: {go:?}");
    let uv = parse_uv_lock("[[package]]\nname = \"urllib3\"\nversion = \"2.2.2\"\n");
    assert!(uv.len() == 1);
    assert!(uv[0].ecosystem == "PyPI");
    assert!(uv[0].name == "urllib3", "uv.lock parse mismatch: {uv:?}");

    versions();
    paged()?;
    classification()
}

fn paged() -> Result<()> {
    use symbiote_core::advisory::LockedPackage;
    use symbiote_engine::advisory::{Page, Query, named};
    let package = |nr: usize| LockedPackage {
        ecosystem: "npm".into(),
        name: format!("p{nr}"),
        version: "1.0.0".into(),
    };
    let packages: Vec<_> = (0..600).map(package).collect();
    let page = |ids: &[&str], next: Option<&str>| Page {
        ids: ids.iter().map(|id| (*id).into()).collect(),
        next: next.map(Into::into),
    };
    let answer = |(package, asked): &Query| match (&package.name[..], asked.as_deref()) {
        ("p0", None) => page(&["A"], Some("2")),
        ("p0", Some("2")) => page(&["A", "B"], None),
        ("p599", None) => page(&["A"], None),
        (_, None) => Page::default(),
        other => panic!("asked again: {other:?}"),
    };
    let mut asked = vec![];
    let found = named(&packages, |batch| {
        asked.push(batch.len());
        Ok(batch.iter().map(answer).collect())
    })?;
    assert_eq!(asked, [256, 256, 89]);
    let found = found
        .iter()
        .map(|(package, id)| (&package.name[..], &id[..]));
    let expected = [("p0", "A"), ("p0", "B"), ("p599", "A")];
    assert_eq!(found.collect::<Vec<_>>(), expected);
    let short = named(&packages, |_| Ok(vec![]));
    assert!(short.is_err(), "a missing answer taken for no hole");
    let endless = |batch: &[Query]| Ok(batch.iter().map(|_| page(&[], Some("on"))).collect());
    assert!(named(&packages, endless).is_err());
    Ok(())
}

fn versions() {
    use symbiote_core::advisory::{Affected, Event, first_fixed, order};
    for (ecosystem, pair) in [
        ("Go", ["0", "0.0.0-20200101000000-abc"]),
        ("Go", ["1.21.9", "v1.22.0-rc.1"]),
        ("crates.io", ["0.2.1-0", "0.2.1"]),
        ("npm", ["1.0.0-alpha.9", "1.0.0-alpha.10"]),
        ("npm", ["1.0.0-rc10", "1.0.0-rc2"]),
        ("npm", ["1.0.0-1", "1.0.0-alpha"]),
        ("npm", ["1.9.9", "1.10.0"]),
        ("PyPI", ["0", "0.0.dev1"]),
        ("PyPI", ["1.0.dev1", "1.0a1"]),
        ("PyPI", ["1.0a1.dev2", "1.0a1"]),
        ("PyPI", ["1.0b2", "1.0rc1"]),
        ("PyPI", ["1.0rc9", "1.0rc10"]),
        ("PyPI", ["1.0c1", "1.0"]),
        ("PyPI", ["1.0", "1.0.post1"]),
        ("PyPI", ["1.0-1", "1.0.post2"]),
        ("PyPI", ["2026.1", "1!1.0"]),
    ] {
        assert!(order(ecosystem, pair[0], pair[1]).is_lt(), "{pair:?}");
        assert!(order(ecosystem, pair[1], pair[0]).is_gt(), "{pair:?}");
    }
    let range = |limits: &[&str]| {
        let mut events = vec![Event::Introduced("0".into()), Event::Fixed("1.5".into())];
        events.push(Event::Introduced("1.6".into()));
        events.extend(limits.iter().map(|at| Event::Limit((*at).into())));
        [
            Affected::Range(events),
            Affected::Range(vec![
                Event::Introduced("0".into()),
                Event::Fixed("1.7".into()),
            ]),
        ]
    };
    for (limits, fixed) in [
        (&[][..], None),
        (&["*"][..], None),
        (&["1.2", "1.6.5"][..], Some("1.7")),
        (&["1.2", "2.0"][..], None),
    ] {
        let found = first_fixed("npm", &range(limits), "1.0");
        assert_eq!(found.as_deref(), fixed, "{limits:?}");
    }
    let mut open = range(&[]);
    open[0] = Affected::Range(vec![
        Event::Introduced("0".into()),
        Event::Limit("*".into()),
    ]);
    assert_eq!(first_fixed("npm", &open, "1.0"), None, "a star that ends");
    assert!(order("npm", "1.0.0", "v1.0.0+build").is_eq());
    assert!(order("PyPI", "1.0", "1.0.0+local").is_eq());
    assert!(order("PyPI", "1.0RC1", "1.0-c.1").is_eq());
}

fn classification() -> Result<()> {
    use symbiote_core::{
        Severity,
        advisory::{LockedPackage, classify},
    };
    use symbiote_engine::advisory::Report;
    let package = LockedPackage {
        ecosystem: "PyPI".into(),
        name: "some-pkg".into(),
        version: "1.0".into(),
    };
    let entry = |name: &str, events: Value| {
        let package = json!({"ecosystem":"PyPI","name":name});
        json!({"package":package,"ranges":[{"type":"ECOSYSTEM","events":events}]})
    };
    let about = |id: &str, aliases: &[&str], word: &str, affected: &Value| -> Result<_> {
        let report = json!({"id":id,"aliases":aliases,"summary":format!(" {id} "),
            "database_specific":{"severity":word},"affected":affected});
        Ok(serde_json::from_value::<Report>(report)?.about(&package))
    };
    let first = json!([
        entry("other", json!([{"introduced":"0"},{"fixed":"1.0.1"}])),
        entry(
            "Some_Pkg",
            json!([{"introduced":"0"},{"fixed":"1.1"},
            {"introduced":"1.2"},{"fixed":"1.4"}])
        ),
    ]);
    let mut second = json!([entry(
        "some.pkg",
        json!([{"introduced":"0"},{"fixed":"1.3"}])
    )]);
    second[0]["versions"] = json!(["1.0", "1.4.0"]);
    let ranges = second[0]["ranges"].as_array_mut().context("no ranges")?;
    ranges.push(json!({"type":"GIT","events":[{"introduced":"0"},{"limit":"a"}]}));
    let limited = json!([{"introduced":"1.4.1"},{"limit":"1.4.2"},{"fixed":"1.5"}]);
    ranges.push(json!({"type":"ECOSYSTEM","events":limited}));
    let open = json!([entry(
        "some-pkg",
        json!([{"introduced":"0"},{"last_affected":"2.0"}])
    )]);
    let all = [
        about("PYSEC-1", &["CVE-1"], "", &first)?,
        about("OTHER-1", &["GHSA-1"], "HIGH", &second)?,
        about("GHSA-2", &["CVE-2"], "low", &open)?,
        about("GHSA-1", &["CVE-1"], "moderate", &json!([]))?,
    ];
    for turn in 0..all.len() {
        let mut turned = all.to_vec();
        turned.rotate_left(turn);
        let holes = classify(&package, turned.into_iter().flatten().collect());
        assert_eq!(holes.len(), 2, "one hole twice, or two as one: {holes:?}");
        let hole = holes.iter().find(|hole| hole.id == "GHSA-1");
        let hole = hole.context("the best known name is missing")?;
        assert_eq!(hole.aliases, ["CVE-1", "OTHER-1", "PYSEC-1"]);
        assert_eq!(hole.severity, Severity::High, "the milder word won");
        assert_eq!(hole.fixed, "1.5", "a version that another range holds");
        let open = holes.iter().find(|hole| hole.id == "GHSA-2");
        assert_eq!(open.context("a hole is missing")?.fixed, "none yet");
    }
    assert_eq!(
        all[0].as_ref().map(|entry| &entry.summary[..]),
        Some("PYSEC-1")
    );
    let mal = about("MAL-1", &[], "low", &json!([]))?.context("a planted package")?;
    assert_eq!(mal.severity, Severity::Critical);
    notices(&package)
}

fn notices(package: &symbiote_core::advisory::LockedPackage) -> Result<()> {
    use symbiote_engine::advisory::Report;
    let named = json!({"ecosystem": package.ecosystem, "name": package.name});
    for events in [
        json!(null),
        json!([{"introduced":0}]),
        json!([{"fixd":"1.0"}]),
    ] {
        let ranges = json!([{"type":"SEMVER","events":events}]);
        let report = json!({"id":"R-1","affected":[{"package":named,"ranges":ranges}]});
        let report = serde_json::from_value::<Report>(report);
        assert!(report.is_err(), "a range nobody can read taken for none");
    }
    for (key, value, is_kept) in [
        ("withdrawn", json!("2026-01-01T00:00:00Z"), false),
        ("informational", json!("unmaintained"), false),
        ("informational", json!("unsound"), true),
    ] {
        let mut report = json!({"id":"R-1","affected":[{"package": named}]});
        report[key] = value.clone();
        report["affected"][0]["database_specific"] = json!({ key: value });
        let report: Report = serde_json::from_value(report)?;
        assert_eq!(report.about(package).is_some(), is_kept, "{key}");
    }
    Ok(())
}

fn symbol_sweep() -> Result<()> {
    use symbiote_engine::normalized_text;
    assert!(
        normalized_text("  a()\n\n    b()\n") == normalized_text("a()\nb()\n"),
        "normalized_text failed"
    );
    Ok(())
}

fn credential_store_sweep() -> Result<()> {
    use symbiote_providers::github::{store_forget, store_load, store_save};
    let dir = tempfile::tempdir()?;
    let store_dir = dir.path().join("vault");
    let file = store_dir.join("github-session.json");
    assert!(store_load(&file)?.is_none(), "missing store not None");
    let payload = br#"{
    "Active": {
        "issued": 100,
        "grant": {
            "access_token": "ghu_abc",
            "refresh_token": "ghr_xyz",
            "expires_in": 3600,
            "refresh_token_expires_in": 86400,
            "token_type": "bearer"
        }
    }
}"#;
    store_save(&file, payload)?;
    assert!(
        store_load(&file)?.as_deref() == Some(payload.as_slice()),
        "store round-trip mismatch"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fmode = std::fs::symlink_metadata(&file)?.permissions().mode() & 0o777;
        let dmode = std::fs::symlink_metadata(&store_dir)?.permissions().mode() & 0o777;
        assert!(fmode == 0o600);
        assert!(dmode == 0o700, "wrong modes {fmode:o}/{dmode:o}");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
        assert!(store_load(&file).is_err(), "loose permissions accepted");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
        let link = store_dir.join("link-session.json");
        std::os::unix::fs::symlink(&file, &link)?;
        assert!(store_load(&link).is_err());
        assert!(store_save(&link, payload).is_err());
        assert!(store_forget(&link).is_err(), "symlink path accepted");
    }
    let big = vec![b'x'; 5000];
    assert!(
        store_save(&file, &big).is_err(),
        "oversized credential accepted"
    );
    store_forget(&file)?;
    assert!(store_load(&file)?.is_none(), "store_forget left file");
    store_forget(&file)?;
    Ok(())
}
