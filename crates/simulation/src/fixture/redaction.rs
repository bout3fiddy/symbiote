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

const OPEN: [&str; 7] = [
    "ci/all.sh",
    "ci/lint.sh",
    "native.c",
    "tools/a.sql",
    "tools/latest.css",
    "tools/page.tmpl",
    "tools/run.sh",
];
const SETUP: &str = "web/jest.setup.js";
const SHUT: [&str; 32] = [
    ".github/check.sh",
    "Jenkinsfile",
    "api/user.pb.go",
    "api/user_pb2.py",
    "azure-pipelines.yml",
    "biome.jsonc",
    "ci/check.sh",
    "ci/pipeline.yml",
    "ci/types.sh",
    "config/production.yaml",
    "docs/guide.rst",
    "generated/a.sql",
    "native/ViewTests.swift",
    "native/testdata/a.sql",
    "native/view.snap",
    "private/tool.sh",
    "promise.md",
    "shared/tool.sh",
    "spec/spec_helper.rb",
    "tools/Cargo.toml",
    "tools/a.config.js",
    "tools/conftest.py",
    "tools/go.sum",
    "tools/package.json",
    "tools/rule.cfg",
    "tools/rule.tla",
    "tools/run",
    "tools/test_cli.py",
    "tools/uv.lock",
    "tools/words.json",
    "tools/x.min.js",
    "web/npm-shrinkwrap.json",
];

pub(super) fn replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"lint":"sh ci/lint.sh",
            "test":"sh ./ci/check.sh","typecheck":"sh ci/types.sh"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let named = KEPT.iter().chain(&SENT).chain(&OPEN).chain(&SHUT);
    for path in named.chain([&SETUP]) {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().context("folder")?)?;
        fs::write(file, "{}\n")?;
    }
    fs::write(dir.path().join("clip.mp4"), [0; 256 * 1024])?;
    fs::write(dir.path().join("film.mp4"), [0; 256 * 1024 + 1])?;
    repo.git(&["add", "-f", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let policy = dir.path().join(".git/policy.json");
    let scope = r#"{"exclude":["private"],"references":["shared"]}"#;
    fs::write(&policy, scope)?;
    repo.policy(Some(&policy))?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    assert_eq!(inv.kept, KEPT, "the first look names the wrong files");
    let plan = repo.plan(inv, Runtime::Bun)?;
    let snap = repo.snapshot(&plan)?;
    assert!(plan.editable.keys().eq([case.path, SETUP]));
    for path in OPEN {
        assert!(plan.context.iter().any(|name| name == path), "{path}");
        let edit = whole(snap.path(), edits(&[[path, "{}", "changed"]]))?;
        assert!(snap.patched(&plan, &edit).is_some(), "{path}");
    }
    for path in SHUT.iter().chain(&KEPT) {
        assert!(!plan.repairable.contains_key(*path), "{path}");
    }
    let python = repo.plan(repo.discover(Some(Runtime::Python))?, Runtime::Python)?;
    assert!(python.repairable.contains_key(case.path));
    assert!(!python.repairable.contains_key(SETUP));
    let checks = r#"{"checks":[["sh","-c","./ci/all.sh&&bun test"],["npm","run","lint"]]}"#;
    intent::commit(&repo, ".symbiote.json", Some(checks))?;
    let scope = r#"{"include":["range.ts","ci","tools"],"references":["tools/run.sh"]}"#;
    fs::write(&policy, scope)?;
    repo.policy(Some(&policy))?;
    let narrow = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
    for path in OPEN {
        let is_in = path.starts_with("tools/") && path != "tools/run.sh";
        assert_eq!(narrow.repairable.contains_key(path), is_in, "{path}");
    }
    let outside = whole(snap.path(), edits(&[["native.c", "{}", "changed"]]))?;
    assert!(snap.patched(&narrow, &outside).is_none());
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
