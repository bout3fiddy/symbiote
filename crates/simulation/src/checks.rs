use anyhow::{Context, Result};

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

    classification(&bun[0])
}

fn classification(pkg: &symbiote_core::advisory::LockedPackage) -> Result<()> {
    use symbiote_core::{
        Severity,
        advisory::{AdvisoryInput, classify, dedup_advisories},
    };
    let base_entry = |id: &str| AdvisoryInput {
        id: id.into(),
        aliases: vec!["CVE-2026-0001".into()],
        summary: "bad input".into(),
        details: String::new(),
        withdrawn: false,
        informational: None,
        severity: Some("moderate".into()),
        fixed: Some("1.2.4".into()),
    };
    let mut withdrawn = base_entry("GHSA-1");
    withdrawn.withdrawn = true;
    assert!(classify(pkg, &withdrawn).is_none(), "withdrawn accepted");
    let mut unmaint = base_entry("GHSA-2");
    unmaint.informational = Some("unmaintained".into());
    assert!(
        classify(pkg, &unmaint).is_none(),
        "unmaintained informational accepted"
    );
    let mut unsound = base_entry("GHSA-3");
    unsound.informational = Some("unsound".into());
    let rec1 = classify(pkg, &unsound).context("unsound rejected")?;
    assert!(
        rec1.severity == Severity::Medium,
        "moderate severity mismatch"
    );
    let mal = classify(pkg, &base_entry("MAL-2026-99")).context("MAL rejected")?;
    assert!(
        mal.severity == Severity::Critical,
        "MAL severity not critical"
    );
    let deduped = dedup_advisories(vec![rec1, mal]);
    assert!(deduped.len() == 1, "alias dedup failed: {deduped:?}");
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
