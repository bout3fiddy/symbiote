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

const KEPT: [&str; 15] = [
    ".aws/credentials",
    ".credentials/token",
    ".docker/config.json",
    ".env.example",
    ".secrets",
    ".secrets.yml",
    "config/credentials",
    "config/secrets.prod.yml",
    "credentials.json",
    "deploy/prod.env",
    "fixtures/cert.pem",
    "live.tfstate",
    "my-service-account.json",
    "prod.tfvars",
    "secrets/private.key",
];
const SENT: [&str; 4] = [
    "config/secrets.yml.erb",
    "credentials/list.json",
    "secret_santa.json",
    "secrets.py",
];

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    for path in KEPT.iter().chain(&SENT) {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().context("folder")?)?;
        fs::write(file, "{}\n")?;
    }
    fs::write(dir.path().join("clip.mp4"), [0; 256 * 1024])?;
    fs::write(dir.path().join("film.mp4"), [0; 256 * 1024 + 1])?;
    repo.git(&["add", "-f", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    assert_eq!(inv.kept, KEPT, "the first look names the wrong files");
    let plan = repo.plan(inv, Runtime::Bun, "", 0)?;
    let snap = repo.snapshot(&plan)?;
    assert!(SENT.iter().all(|path| snap.path().join(path).is_file()));
    for secret in KEPT {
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
