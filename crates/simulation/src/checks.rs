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
    use symbiote_engine::mutant::{extract_diff_symbols, normalized_text};
    let syms = extract_diff_symbols(
        "const ok = check_guest_token(req)\n",
        "const ok = check_guest_token(req) && verify_board_scope(req)\n",
        8,
    );
    assert!(
        syms.iter().any(|s| s == "verify_board_scope"),
        "extract_diff_symbols missed domain symbol: {syms:?}"
    );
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
