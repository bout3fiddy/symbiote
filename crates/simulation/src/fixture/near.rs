use super::intent::commit;
use super::*;

const FILES: [(&str, &str); 8] = [
    ("foo.ts", "export const foo = 1\n"),
    ("[f]oo.ts", "export const route = 1\n"),
    ("far.ts", "export const far = 1\n"),
    ("foo/index.ts", "export const inner = 1\n"),
    (
        "foo/client.ts",
        "import { inner } from './index'\nexport const client = inner\n",
    ),
    (
        "user.ts",
        "import { foo } from './foo'\nexport const user = foo\n",
    ),
    (
        "able.ts",
        "import { foo } from './foo.ts'\nexport const able = foo\n",
    ),
    (
        "talker.ts",
        "// Nothing here uses foo, see './fool'\nexport const talker = 1\n",
    ),
];

pub(super) fn neighbours() -> Result<()> {
    let dir = tempdir()?;
    let repo = empty_repo(dir.path())?;
    commit(
        &repo,
        "package.json",
        Some("{\"name\":\"near\",\"scripts\":{\"test\":\"bun test\"}}\n"),
    )?;
    for (path, text) in FILES {
        commit(&repo, path, Some(text))?;
    }
    fs::create_dir_all(&repo.state_dir)?;
    symbiote_engine::atomic(&repo.state_dir, "policy.json", br#"{"max_files":4}"#)?;
    let near = |target: &str| -> Result<Vec<String>> {
        let found = repo.discover(Some(Runtime::Bun))?;
        let plan = repo.plan_for_target(found, Runtime::Bun, target, None, None)?;
        Ok(plan.companions.into_iter().map(|file| file.path).collect())
    };
    let together = |paths: &[&str], words: &str| -> Result<()> {
        for path in paths {
            let text = fixture_text(repo.root.join(path))?;
            fs::write(repo.root.join(path), format!("{text}// {words}\n"))?;
        }
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", words])?;
        Ok(())
    };
    assert_eq!(near("foo.ts")?, ["able.ts", "user.ts"]);
    assert_eq!(near("user.ts")?, ["foo.ts"]);
    assert_eq!(near("foo/index.ts")?, ["foo/client.ts"]);
    assert_eq!(near("foo/client.ts")?, ["foo/index.ts"]);
    for alone in ["[f]oo.ts", "talker.ts"] {
        assert!(near(alone)?.is_empty(), "{alone} has a neighbour");
    }
    together(&["foo.ts", "far.ts"], "two")?;
    assert_eq!(near("foo.ts")?, ["far.ts", "able.ts", "user.ts"]);
    assert_eq!(near("far.ts")?, ["foo.ts"]);
    together(&["foo.ts", "talker.ts", "user.ts"], "three")?;
    assert_eq!(near("foo.ts")?, ["far.ts", "user.ts", "talker.ts"]);
    assert_eq!(near("talker.ts")?, ["foo.ts", "user.ts"]);
    assert!(near("[f]oo.ts")?.is_empty(), "a path was read as a pattern");
    Ok(())
}
