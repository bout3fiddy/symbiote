use super::*;
use std::ffi::OsStr;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let hidden = dir.path().join("tools/demo");
    for folder in ["objects", "refs"] {
        fs::create_dir_all(hidden.join(folder))?;
    }
    fs::write(hidden.join("HEAD"), "ref: refs/heads/main\n")?;
    let config = "[core]\n\tbare = false\n\tworktree = .\n";
    fs::write(hidden.join("config"), config)?;
    assert!(Repo::open(&hidden).is_err(), "obeyed a hidden repository");
    let path = OsStr::new("./bin::/usr/bin:node_modules/.bin:.:/bin");
    assert_eq!(
        process::absolute(path),
        "/usr/bin:/bin",
        "searches the project"
    );
    let mut git = Command::new("git");
    let mut set = process::guarded(&mut git).get_envs();
    assert!(set.any(|(name, _)| name == "PATH"), "keeps the search path");
    converted_history(&repo, case)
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
