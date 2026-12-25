use super::*;
use std::ffi::OsStr;
use symbiote_engine::Patch;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let hidden = dir.path().join("tools/demo");
    for folder in ["objects", "refs"] {
        fs::create_dir_all(hidden.join(folder))?;
    }
    fs::write(hidden.join("HEAD"), "ref: refs/heads/main\n")?;
    let config = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = .\n";
    fs::write(hidden.join("config"), config)?;
    assert!(Repo::open(&hidden).is_err(), "obeyed a hidden repository");
    let path = OsStr::new("./bin::/usr/bin:node_modules/.bin:.:/bin");
    assert_eq!(
        process::absolute(path),
        "/usr/bin:/bin",
        "searches the project"
    );
    let own = std::env::var_os("PATH").context("no search path")?;
    let mut git = Command::new("git");
    let mut set = process::guarded(&mut git).get_envs();
    let is_set = set.any(|(name, _)| name == "PATH");
    let is_due = process::absolute(&own) != own;
    assert_eq!(is_set, is_due, "sets the search path only to leave out");
    converted_history(&repo, case)?;
    linked_files(&repo, case)
}

fn linked_files(repo: &Repo, case: Sample) -> Result<()> {
    std::os::unix::fs::symlink("/etc/passwd", repo.root.join("leak.ts"))?;
    fs::create_dir_all(repo.root.join("demo/node_modules"))?;
    for path in ["demo/node_modules/x.ts", "test.ts"] {
        fs::write(repo.root.join(path), case.source)?;
    }
    repo.git(&["add", "-f", "--", "leak.ts", "demo", "test.ts"])?;
    let nested = format!("160000,{},nested", repo.base()?.head);
    repo.git(&["update-index", "--add", "--cacheinfo", &nested])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "links"])?;
    let inventory = repo
        .discover(Some(Runtime::Bun))
        .context("refused a link")?;
    let plan = repo.plan(inventory, Runtime::Bun, "", 0)?;
    assert_eq!(plan.targets, 1, "hunts in a test, a link or a package");
    let snapshot = repo.snapshot(&plan)?;
    for path in ["leak.ts", "nested", "demo"] {
        let copied = snapshot.path().join(path).symlink_metadata();
        assert!(copied.is_err(), "copied {path}");
    }
    let fix = Patch {
        path: case.path.into(),
        mode: "100644".into(),
        contents: String::new(),
    };
    let (branch, commit) = repo.publish(&plan.base, vec![fix.clone()], 1, 1_000)?;
    let again = repo.publish(&plan.base, vec![fix], 1, 1_000)?;
    assert_eq!(again, (branch, commit.clone()), "a repeated step differs");
    let kept = repo.git(&["ls-tree", &commit, "leak.ts", "nested", "demo"])?;
    assert_eq!(kept.lines().count(), 3, "a fix dropped what was left out");
    Ok(())
}

fn converted_history(repo: &Repo, case: Sample) -> Result<()> {
    let ran = repo.root.join("ran");
    let convert = format!("touch '{}'; cat", ran.display());
    repo.git(&["config", "diff.leak.textconv", &convert])?;
    fs::write(repo.root.join(".gitattributes"), "* diff=leak\n")?;
    fs::write(repo.root.join(case.path), format!("{}\n", case.source))?;
    repo.git(&["add", "--", case.path, ".gitattributes"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "change"])?;
    let inventory = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inventory, Runtime::Bun, "", 0)?;
    assert!(plan.change_diff.is_some(), "lost the history of a file");
    assert!(!ran.exists(), "a project chose a program to run");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let snapshot = repo.snapshot(&plan)?;
        let mode = snapshot.path().metadata()?.permissions().mode();
        assert_eq!(mode & 0o077, 0, "others can read the snapshot");
    }
    Ok(())
}
