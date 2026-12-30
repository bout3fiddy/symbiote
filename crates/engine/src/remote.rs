use crate::Unavailable;
use crate::git::{Repo, command, private_dir, scratch};
use crate::process::run;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const CLONE_SECS: u64 = 300;
const OUTPUT_BYTES: usize = 8192;
const ATTACHED_MAX: usize = 16;
const UPDATES_MAX: usize = 5;
const UPDATE_MAX: Duration = Duration::from_secs(30);
const UPDATE_PAUSE: Duration = Duration::from_millis(100);
const LOCAL_PREFIX: &str = "refs/heads/";
const TRACKING_PREFIX: &str = "refs/remotes/origin/";
const RENAMED: Unavailable = Unavailable("The default branch changed. Check the branch name.");
const REWOUND: Unavailable = Unavailable("The default branch moved back. Reconcile the checkout.");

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

pub fn attached() -> Result<Vec<Repo>> {
    let root = storage_home()?.join("repos");
    assert!(root.is_absolute());
    if !root.try_exists()? {
        return Ok(vec![]);
    }
    let mut dirs = fs::read_dir(&root)?
        .take(ATTACHED_MAX * 4)
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    dirs.sort_unstable();
    let named = |dir: &PathBuf| dir.file_name().is_some_and(|name| name.len() == 64);
    let repos: Vec<Repo> = dirs
        .iter()
        .filter(|dir| named(dir))
        .filter_map(|dir| Repo::open(dir).ok())
        .take(ATTACHED_MAX)
        .collect();
    assert!(repos.len() <= ATTACHED_MAX);
    assert!(repos.iter().all(|repo| repo.state_dir.is_absolute()));
    Ok(repos)
}

fn clone_into(source: &str, root: &Path, dest: &Path) -> Result<()> {
    assert_eq!(dest.parent(), Some(root));
    assert!(!source.starts_with('-'));
    let dir = private_dir(root)?;
    let checkout = dir.path().join("checkout");
    assert!(checkout.starts_with(root));
    assert_ne!(checkout, dest);
    run(
        command(root, |git| {
            git.args([
                "clone",
                "--quiet",
                "--single-branch",
                "--no-local",
                "--no-tags",
                "--template=",
                "--",
                source,
            ])
            .arg(&checkout)
        }),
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
    let candidate = source.to_str().filter(|_| !source.is_dir());
    let is_remote = candidate.map(remote).transpose()?.unwrap_or(false);
    if !is_remote {
        let repo = Repo::open(source)?;
        assert!(repo.upstream.is_none());
        return Ok(Connection { repo, _temp: None });
    }
    let url = candidate.context("missing Git URL")?;
    let temporary = matches!(access, Access::Preview)
        .then(scratch)
        .transpose()?;
    assert_eq!(temporary.is_some(), matches!(access, Access::Preview));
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
        .strip_prefix(TRACKING_PREFIX)
        .context("invalid upstream")?;
    ensure!(!branch.is_empty(), "missing upstream branch");
    let (_, target) = tracking_refs(branch);
    assert_eq!(upstream, target);
    repo.upstream = Some(branch.to_owned());
    Ok(Connection {
        repo,
        _temp: temporary,
    })
}

fn tracking_refs(branch: &str) -> (String, String) {
    assert!(!branch.is_empty());
    let source = format!("{LOCAL_PREFIX}{branch}");
    let target = format!("{TRACKING_PREFIX}{branch}");
    assert_ne!(source, target);
    assert!(!target.starts_with(LOCAL_PREFIX));
    (source, target)
}

impl Repo {
    pub fn manual_delivery(&self, run: u64) -> Result<()> {
        assert!(run > 0);
        let sql = "UPDATE line SET after_ms = 0,
            body = json_set(json_remove(body, '$.group', '$.on'),
                '$.policy', NULL, '$.phase', 'preparing')
            WHERE kind = 'approval' AND run = ?1 AND state = 'waiting'
                AND body ->> '$.policy' IS NOT NULL AND body ->> '$.proven_on' IS NULL AND
                coalesce(body ->> '$.phase.publishing', body ->> '$.phase.merging') IS NOT NULL";
        self.change(|db| {
            ensure!(db.execute(sql, [run])? == 1, "the delivery went on");
            let row = crate::acceptance::approval(db, run)?.context("missing approval")?;
            assert!(!row.is_delivered());
            assert!(row.approval()?.phase.sha().is_none());
            Ok(())
        })
    }

    pub fn refresh(&self) -> Result<()> {
        let begun = Instant::now();
        let mut done = self.update();
        for tries in 1..UPDATES_MAX {
            let retry = done.as_ref().is_err_and(|e| !e.is::<Unavailable>());
            if !retry || begun.elapsed() > UPDATE_MAX {
                break;
            }
            thread::sleep(UPDATE_PAUSE * (1 << tries));
            done = self.update();
        }
        done
    }

    fn update(&self) -> Result<()> {
        let Some(branch) = &self.upstream else {
            return Ok(());
        };
        let base = self.base()?;
        ensure!(
            base.branch == *branch && self.clean()?,
            "managed checkout changed, inspect it before refreshing"
        );
        if self.upstream_current()? {
            return Ok(());
        }
        let (source, target) = tracking_refs(branch);
        self.git(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "origin",
            &format!("{source}:{target}"),
        ])
        .context("could not refresh the remote branch")?;
        let tip = self.git(&["rev-parse", &target])?;
        if base.head != tip {
            let _still = self.hold_head()?;
            ensure!(self.has(&base.head, &tip), REWOUND);
            self.git(&["merge", "--ff-only", "--no-autostash", "--no-edit", &tip])
                .context("managed branch diverged, reconcile locally before continuing")?;
        }
        Ok(())
    }

    pub fn upstream_current(&self) -> Result<bool> {
        let Some(branch) = &self.upstream else {
            return Ok(true);
        };
        let (source, target) = tracking_refs(branch);
        let now = self.git(&["ls-remote", "--symref", "origin", "HEAD", &source])?;
        let mut lines = now.lines();
        let first = lines.next().context(RENAMED)?;
        let head = if first.starts_with("ref: ") {
            ensure!(first == format!("ref: {source}\tHEAD"), RENAMED);
            lines.next().context(RENAMED)?
        } else {
            first
        };
        let tip = head.strip_suffix("\tHEAD").context(RENAMED)?;
        ensure!(
            lines.any(|line| line == format!("{tip}\t{source}")),
            RENAMED
        );
        let local = self.base()?.head;
        ensure!(
            tip.len() == local.len() && tip.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid upstream revision"
        );
        let known = self.git(&["rev-parse", &target])?;
        if tip == local {
            return Ok(tip == known);
        }
        let ahead = self.has(tip, &local);
        ensure!(!ahead || tip == known && !self.automatic()?, REWOUND);
        Ok(ahead)
    }
}
