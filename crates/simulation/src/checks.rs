use anyhow::{Context, Result};

pub(super) fn replay() -> Result<()> {
    advisory_sweep()?;
    mutant_sweep()?;
    triage_sweep()?;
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
    assert!(symbiote_core::is_strictly_additive("a\nb\n", "a\nb\nc\n"));
    assert!(symbiote_core::is_strictly_additive("a\nb\n", "a\nx\nb\n"));
    assert!(!symbiote_core::is_strictly_additive("a\nb\n", "a\nb\n"));
    assert!(!symbiote_core::is_strictly_additive("a\nb\n", "a\nc\n"));
    assert!(
        !symbiote_core::is_strictly_additive("a\nb\n", "a\n"),
        "additive hardening check mismatch"
    );

    Ok(())
}
fn advisory_sweep() -> Result<()> {
    use symbiote_providers::lockfiles::{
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

    classify(&bun[0])
}

fn classify(pkg: &symbiote_core::advisory::LockedPackage) -> Result<()> {
    use symbiote_core::{
        Severity,
        advisory::{OsvVulnInput, classify_osv, dedup_advisories},
    };
    let base_entry = |id: &str| OsvVulnInput {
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
    assert!(
        classify_osv(pkg, &withdrawn).is_none(),
        "withdrawn accepted"
    );
    let mut unmaint = base_entry("GHSA-2");
    unmaint.informational = Some("unmaintained".into());
    assert!(
        classify_osv(pkg, &unmaint).is_none(),
        "unmaintained informational accepted"
    );
    let mut unsound = base_entry("GHSA-3");
    unsound.informational = Some("unsound".into());
    let rec1 = classify_osv(pkg, &unsound).context("unsound rejected")?;
    assert!(
        rec1.severity == Severity::Medium,
        "moderate severity mismatch"
    );
    let mal = classify_osv(pkg, &base_entry("MAL-2026-99")).context("MAL rejected")?;
    assert!(
        mal.severity == Severity::Critical,
        "MAL severity not critical"
    );
    let deduped = dedup_advisories(vec![rec1, mal]);
    assert!(deduped.len() == 1, "alias dedup failed: {deduped:?}");
    Ok(())
}

fn mutant_sweep() -> Result<()> {
    use symbiote_engine::mutant::{added_line_mutants, extract_diff_symbols, normalized_text};
    let orig = "export const clamp = (n: number, max: number) => {\n  if (n > \
        max) return n\n  return n\n}\n";
    let patched = "export const clamp = (n: number, max: number) => {\n  if (n >= \
        max && max > 0) return max\n  return n\n}\n";
    let mutants = added_line_mutants(orig, patched, 3);
    assert!(!mutants.is_empty());
    assert!(
        mutants.iter().all(|m| m != patched && m != orig),
        "added_line_mutants failed: {mutants:?}"
    );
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

fn triage_sweep() -> Result<()> {
    use symbiote_core::triage::{
        PatchScores, ProbeScores, RepairTier, route_repair, select_context_and_effort, veto_patch,
        veto_probe,
    };
    assert!(
        veto_probe(ProbeScores {
            mocks_target: 7500,
            no_production_call: 0,
            internal_only: 0
        }) == Some("mocks_target")
    );
    assert!(
        veto_probe(ProbeScores {
            mocks_target: 7499,
            no_production_call: 8000,
            internal_only: 0
        }) == Some("no_production_call")
    );
    assert!(
        veto_probe(ProbeScores {
            mocks_target: 0,
            no_production_call: 0,
            internal_only: 9000
        }) == Some("internal_only")
    );
    assert!(
        veto_probe(ProbeScores::default()).is_none(),
        "veto_probe threshold mismatch"
    );
    assert!(
        veto_patch(PatchScores {
            ux_or_cli_drift: 7500,
            overfits_literal: 0,
            weakens_contract: 0
        }) == Some("ux_or_cli_drift")
    );
    assert!(
        veto_patch(PatchScores {
            ux_or_cli_drift: 0,
            overfits_literal: 8000,
            weakens_contract: 0
        }) == Some("overfits_literal")
    );
    assert!(
        veto_patch(PatchScores {
            ux_or_cli_drift: 0,
            overfits_literal: 0,
            weakens_contract: 7500
        }) == Some("weakens_contract")
    );
    assert!(
        veto_patch(PatchScores::default()).is_none(),
        "veto_patch threshold mismatch"
    );
    assert!(route_repair(6499, 6499) == RepairTier::Standard);
    assert!(route_repair(6500, 0) == RepairTier::Heavy);
    assert!(
        route_repair(0, 6500) == RepairTier::Heavy,
        "route_repair threshold mismatch"
    );
    let (ranked, high) = select_context_and_effort(&[(0, 2000), (1, 9000), (2, 5000)], 2, 4999);
    assert!(ranked == vec![1, 2]);
    assert!(!high, "select_context_and_effort low mismatch");
    let (ranked2, high2) = select_context_and_effort(&[(0, 2000), (1, 9000)], 2, 5000);
    assert!(ranked2 == vec![1, 0]);
    assert!(high2, "select_context_and_effort high mismatch");
    Ok(())
}
