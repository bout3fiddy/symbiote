use crate::git::{Repo, command};
use crate::process::run;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

const CLONE_SECS: u64 = 300;
const OUTPUT_BYTES: usize = 8192;

pub enum Access {
    Preview,
    Attach,
    Existing,
}

pub struct Connection {
    pub repo: Repo,
    _temp: Option<TempDir>,
}

fn remote(input: &str) -> Result<bool> {
    let valid = if let Some(rest) = input.strip_prefix("https://") {
        !rest.split('/').next().unwrap_or("").contains('@') && rest.contains('/')
    } else if let Some(rest) = input.strip_prefix("ssh://") {
        let authority = rest.split('/').next().unwrap_or("");
        !authority.is_empty()
            && !authority
                .split_once('@')
                .is_some_and(|(user, _)| user.contains(':'))
    } else if input.starts_with("git@") {
        input.contains(':')
    } else if input.starts_with("file:///") {
        true
    } else if input.contains("://") || input.contains("::") {
        bail!("unsupported Git URL, use HTTPS, SSH or file:///")
    } else {
        return Ok(false);
    };
    ensure!(
        valid
            && !input.contains(['?', '#', '\\'])
            && !input.chars().any(|c| c.is_control() || c.is_whitespace()),
        "invalid Git URL, use Git credentials outside the URL"
    );
    Ok(true)
}

pub fn storage_home() -> Result<PathBuf> {
    let path = std::env::var_os("SYMBIOTE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|dir| Path::new(&dir).join(".symbiote")))
        .context("set SYMBIOTE_HOME")?;
    ensure!(path.is_absolute(), "SYMBIOTE_HOME must be absolute");
    Ok(path)
}

fn clone_into(source: &str, root: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let dir = tempfile::Builder::new().prefix("clone-").tempdir_in(root)?;
    let checkout = dir.path().join("checkout");
    run(
        command(root)
            .args([
                "clone",
                "--quiet",
                "--single-branch",
                "--no-local",
                "--no-tags",
                "--template=",
                "--",
                source,
            ])
            .arg(&checkout),
        vec![],
        OUTPUT_BYTES,
        CLONE_SECS,
    )
    .context("clone failed, check Git access and the remote default branch")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&checkout, fs::Permissions::from_mode(0o700))?;
    }
    fs::rename(&checkout, dest).context("could not publish managed checkout")?;
    Ok(())
}

pub fn connect(source: &Path, access: Access) -> Result<Connection> {
    let Some(url) = source.to_str().filter(|_| !source.is_dir()) else {
        return Ok(Connection {
            repo: Repo::open(source)?,
            _temp: None,
        });
    };
    if !remote(url)? {
        return Ok(Connection {
            repo: Repo::open(source)?,
            _temp: None,
        });
    }
    let temporary = matches!(access, Access::Preview)
        .then(tempdir)
        .transpose()?;
    let root = match &temporary {
        Some(dir) => dir.path().to_owned(),
        None => storage_home()?.join("repos"),
    };
    let checkout = root.join(format!("{:x}", Sha256::digest(url.as_bytes())));
    if !checkout.exists() {
        ensure!(
            !matches!(access, Access::Existing),
            "no managed checkout for this URL"
        );
        clone_into(url, &root, &checkout)?;
    }
    let mut repo = Repo::open(&checkout)?;
    ensure!(
        repo.root.canonicalize()? == checkout.canonicalize()?
            && repo.git(&["config", "--get", "remote.origin.url"])? == url,
        "managed origin mismatch"
    );
    let upstream = repo
        .git(&["symbolic-ref", "refs/remotes/origin/HEAD"])
        .context("remote default branch missing")?;
    let branch = upstream
        .strip_prefix("refs/remotes/origin/")
        .context("invalid upstream")?;
    repo.upstream = Some(branch.to_owned());
    Ok(Connection {
        repo,
        _temp: temporary,
    })
}

impl Repo {
    pub fn refresh(&self) -> Result<()> {
        let Some(branch) = &self.upstream else {
            return Ok(());
        };
        let base = self.base()?;
        ensure!(
            base.branch == *branch && self.clean()?,
            "managed checkout changed, inspect it before refreshing"
        );
        self.git(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "origin",
            &format!("refs/heads/{branch}:refs/remotes/origin/{branch}"),
        ])
        .context("could not refresh the remote branch")?;
        let tip = self.git(&["rev-parse", &format!("refs/remotes/origin/{branch}")])?;
        if base.head != tip {
            self.git(&["merge", "--ff-only", "--no-autostash", "--no-edit", &tip])
                .context("managed branch diverged, reconcile locally before continuing")?;
        }
        Ok(())
    }

    pub fn upstream_current(&self) -> Result<bool> {
        let Some(branch) = &self.upstream else {
            return Ok(true);
        };
        let known = self.git(&["rev-parse", &format!("refs/remotes/origin/{branch}")])?;
        let now = self.git(&[
            "ls-remote",
            "--exit-code",
            "origin",
            &format!("refs/heads/{branch}"),
        ])?;
        Ok(now.split_whitespace().next() == Some(&known)
            && self.git(&["merge-base", &known, "HEAD"])? == known)
    }
}
