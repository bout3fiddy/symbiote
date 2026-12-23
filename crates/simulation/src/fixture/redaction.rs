use super::*;
use symbiote_providers::sandbox::{ARCHIVE_BYTES_MAX, archive};

fn unnamed_archive(root: &Path) -> Result<()> {
    let packed = archive(root)?;
    let mut unzip = Command::new("gzip");
    let raw = process::run(unzip.arg("-dc"), packed, ARCHIVE_BYTES_MAX, 10)?;
    let first = raw.get(..512).context("empty archive")?;
    assert!(first.starts_with(b"./\0"), "archive names its folder");
    let owner = &first[265..329];
    assert!(owner.iter().all(|b| *b == 0), "archive names the account");
    Ok(())
}

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join(".env.example"), "API_KEY=example\n")?;
    fs::create_dir_all(dir.path().join("fixtures"))?;
    fs::write(dir.path().join("fixtures/cert.pem"), "CERTDATA\n")?;
    fs::create_dir_all(dir.path().join("secrets"))?;
    fs::write(dir.path().join("secrets/private.key"), "KEYDATA\n")?;
    fs::create_dir_all(dir.path().join(".aws"))?;
    fs::write(dir.path().join(".aws/credentials"), "ACCESS\n")?;
    fs::write(dir.path().join("live.tfstate"), "{}\n")?;
    fs::write(dir.path().join("clip.mp4"), [0; 256 * 1024])?;
    fs::write(dir.path().join("film.mp4"), [0; 256 * 1024 + 1])?;
    repo.git(&[
        "add",
        "-f",
        ".env.example",
        "fixtures/cert.pem",
        "secrets/private.key",
        ".aws/credentials",
        "live.tfstate",
        "clip.mp4",
        "film.mp4",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inv, Runtime::Bun, "", 0)?;
    let snap = repo.snapshot(&plan)?;
    for secret in [
        ".env.example",
        "fixtures/cert.pem",
        "secrets/private.key",
        ".aws/credentials",
        "live.tfstate",
    ] {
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
    assert!(snap.path().join("clip.mp4").is_file());
    assert!(
        !snap.path().join("film.mp4").exists(),
        "large video sent to every sandbox"
    );
    unnamed_archive(snap.path())
}
