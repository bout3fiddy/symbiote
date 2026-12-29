use super::*;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let first = repo.base()?;
    let at = format!("{}:{}", first.head, case.path);
    let file = ["cat-file", "blob", &at];
    let read = |limit| repo.bytes(&file, vec![], limit);
    let original = case.source.as_bytes();
    assert!(read(1).is_err());
    assert_eq!(read(original.len())?, original);
    assert!(read(original.len() - 1).is_err());
    let branch = format!("main:{}", case.path);
    let moving = ["cat-file", "blob", &branch];
    assert_eq!(repo.bytes(&moving, vec![], 4096)?, original);
    let tree = ["rev-parse", "--verify", "HEAD^{tree}"];
    let earlier = repo.git(&tree)?;
    let frozen = format!("{}^{{tree}}", first.head);
    let fixed = ["rev-parse", "--verify", &frozen];
    assert_eq!(repo.git(&fixed)?, earlier);
    intent::commit(&repo, case.path, Some("changed\n"))?;
    assert_ne!(repo.base()?, first);
    assert_ne!(repo.git(&tree)?, earlier);
    assert_eq!(repo.git(&fixed)?, earlier);
    assert_eq!(repo.bytes(&moving, vec![], 4096)?, b"changed\n");
    assert_eq!(read(original.len())?, original);
    let second = repo.base()?;
    repo.git(&["replace", &first.head, &second.head])?;
    assert_eq!(read(original.len())?, original);
    assert_eq!(repo.git(&fixed)?, earlier);
    let elsewhere = tempdir()?;
    let other = empty_repo(elsewhere.path())?;
    assert!(other.git(&fixed).is_err());
    assert!(other.bytes(&file, vec![], original.len()).is_err());
    other.git(&["fetch", "-q", dir.path().to_str().context("path")?, "main"])?;
    assert_eq!(other.git(&fixed)?, earlier);
    assert_eq!(other.bytes(&file, vec![], original.len())?, original);
    fs::remove_dir_all(elsewhere.path().join(".git"))?;
    let fresh = empty_repo(elsewhere.path())?;
    assert!(fresh.git(&fixed).is_err());
    assert!(other.git(&fixed).is_err());
    assert!(other.bytes(&file, vec![], original.len()).is_err());
    Ok(())
}
