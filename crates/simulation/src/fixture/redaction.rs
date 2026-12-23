use super::*;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join(".env.example"), "API_KEY=example\n")?;
    fs::create_dir_all(dir.path().join("fixtures"))?;
    fs::write(dir.path().join("fixtures/cert.pem"), "CERTDATA\n")?;
    fs::create_dir_all(dir.path().join("secrets"))?;
    fs::write(dir.path().join("secrets/private.key"), "KEYDATA\n")?;
    repo.git(&[
        "add",
        "-f",
        ".env.example",
        "fixtures/cert.pem",
        "secrets/private.key",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inv, Runtime::Bun, "", 0)?;
    let snap = repo.snapshot(&plan)?;
    for secret in [".env.example", "fixtures/cert.pem", "secrets/private.key"] {
        assert!(!plan.context.iter().any(|p| p == secret));
        assert!(
            !snap.path().join(secret).exists(),
            "secret path leaked into snapshot or context: {secret}"
        );
    }
    assert!(
        snap.path().join(case.path).is_file(),
        "normal source missing after redaction"
    );
    Ok(())
}
