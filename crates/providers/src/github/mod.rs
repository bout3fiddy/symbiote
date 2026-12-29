mod delivery;
mod wire;
pub use delivery::{Github, suite_gate, symptoms};
pub use wire::agent;

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use symbiote_core::device::{AccessWindow, Action, Failure, Session};
use symbiote_engine::acceptance::SignIn;

const CLIENT_ID: &str = "Iv23liCXMeNL1mQ90X8I";
const VAULT_BYTES_MAX: usize = 4096;
const RECONNECT: &str = "run symbiote connect github --reauthorize";
const SESSION_FILE: &str = "github-session.json";
const LOCK_FILE: &str = "github.lock";
const REVISION_BYTES: usize = size_of::<u64>();
#[cfg(unix)]
const DIRECTORY_PERMISSIONS: u32 = 0o700;
#[cfg(unix)]
const FILE_PERMISSIONS: u32 = 0o600;
#[cfg(unix)]
const _: () = {
    assert!(DIRECTORY_PERMISSIONS & 0o077 == 0);
    assert!(FILE_PERMISSIONS & 0o077 == 0);
    assert!(FILE_PERMISSIONS & 0o111 == 0);
    assert!(DIRECTORY_PERMISSIONS & 0o100 != 0);
};
const _: () = {
    assert!(REVISION_BYTES == 8);
    assert!(VAULT_BYTES_MAX > REVISION_BYTES);
    assert!(VAULT_BYTES_MAX < usize::MAX);
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Connect,
    Status,
    Reauthorize,
    Forget,
}

fn failure(error: Failure) -> anyhow::Error {
    match error {
        Failure::Invalid => anyhow!("invalid GitHub data or clock, {RECONNECT}"),
        Failure::Expired => anyhow!("GitHub device code expired, {RECONNECT}"),
        Failure::Denied => anyhow!("GitHub authorization declined"),
        Failure::Disabled => anyhow!("enable Device Flow in GitHub App settings"),
        Failure::Reauthorize => anyhow!("GitHub authorization expired, {RECONNECT}"),
        Failure::Unexpected => anyhow!("GitHub rejected authorization, {RECONNECT}"),
    }
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn symbiote_dir() -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(home.is_absolute(), "expected an absolute home directory");
    let dir = home.join(".symbiote");
    assert_eq!(dir.parent(), Some(home.as_path()));
    assert_ne!(LOCK_FILE, SESSION_FILE);
    ensure_dir(&dir)?;
    Ok(dir)
}

fn ensure_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_dir(),
                "invalid GitHub credential directory"
            );
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            #[cfg(unix)]
            fs::DirBuilder::new()
                .recursive(true)
                .mode(DIRECTORY_PERMISSIONS)
                .create(dir)?;
            #[cfg(not(unix))]
            fs::create_dir_all(dir)?;
        }
        Err(err) => return Err(err.into()),
    }
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(DIRECTORY_PERMISSIONS))?;
    Ok(())
}

fn lock(change: bool) -> Result<(File, u64)> {
    let dir = symbiote_dir()?;
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    opts.mode(FILE_PERMISSIONS);
    let mut file = opts.open(dir.join(LOCK_FILE))?;
    file.try_lock()
        .context("another GitHub sign-in is in progress")?;
    let mut bytes = [0; REVISION_BYTES];
    match file.metadata()?.len() {
        0 => (),
        8 => file.read_exact(&mut bytes)?,
        _ => bail!("invalid GitHub sign-in revision"),
    }
    let mut revision = u64::from_be_bytes(bytes);
    if change {
        let old_revision = revision;
        revision = revision
            .checked_add(1)
            .context("sign-in revision exhausted")?;
        assert!(revision > old_revision);
        file.rewind()?;
        file.write_all(&revision.to_be_bytes())?;
        file.sync_all()?;
        ensure!(
            file.metadata()?.len() == REVISION_BYTES as u64,
            "invalid saved revision"
        );
    }
    Ok((file, revision))
}

pub fn store_load(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    ensure!(
        !meta.file_type().is_symlink() && meta.is_file(),
        "invalid GitHub credential path"
    );
    #[cfg(unix)]
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "invalid GitHub credential permissions"
    );
    ensure!(
        meta.len() <= VAULT_BYTES_MAX as u64,
        "oversized GitHub credential"
    );
    let file = File::open(path)?;
    let opened = file.metadata()?;
    ensure!(opened.is_file(), "invalid GitHub credential path");
    #[cfg(unix)]
    ensure!(
        opened.permissions().mode() & 0o077 == 0,
        "invalid GitHub credential permissions"
    );
    ensure!(
        opened.len() <= VAULT_BYTES_MAX as u64,
        "oversized GitHub credential"
    );
    let mut data = Vec::with_capacity(opened.len() as usize);
    file.take(VAULT_BYTES_MAX as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= VAULT_BYTES_MAX, "oversized GitHub credential");
    Ok(Some(data))
}

pub fn store_save(path: &Path, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= VAULT_BYTES_MAX, "oversized GitHub credential");
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("invalid GitHub credential path")?;
    ensure_dir(parent)?;
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            !meta.file_type().is_symlink() && meta.is_file(),
            "invalid GitHub credential path"
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Err(err) => return Err(err.into()),
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(
        ".github-session.{}.{nanos}.tmp",
        std::process::id()
    ));
    ensure!(tmp != path, "invalid GitHub credential path");
    assert_eq!(tmp.parent(), Some(parent));
    assert_ne!(tmp.file_name(), Some(LOCK_FILE.as_ref()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(FILE_PERMISSIONS);
    let mut file = opts.open(&tmp)?;
    let write_res = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    #[cfg(unix)]
    if let Err(err) = fs::set_permissions(&tmp, fs::Permissions::from_mode(FILE_PERMISSIONS)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    ensure!(
        store_load(path)?.is_some_and(|stored| stored == data),
        "GitHub credential not saved"
    );
    Ok(())
}

pub fn store_forget(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            !meta.file_type().is_symlink() && meta.is_file(),
            "invalid GitHub credential path"
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn load(path: &Path) -> Result<Option<Session>> {
    let Some(data) = store_load(path)? else {
        return Ok(None);
    };
    assert!(data.len() <= VAULT_BYTES_MAX);
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|_| anyhow!("invalid GitHub credential, {RECONNECT}"))
}

fn save(path: &Path, session: &Session) -> Result<()> {
    let data = serde_json::to_vec(session)?;
    assert_eq!(path.file_name(), Some(SESSION_FILE.as_ref()));
    if matches!(session, Session::Refreshing) {
        assert!(data == br#""Refreshing""#);
    }
    store_save(path, &data)
}

pub fn connect(mode: Mode, prompt: impl FnOnce(&str, &str)) -> Result<Option<wire::Identity>> {
    let (_guard, revision) = lock(mode != Mode::Status)?;
    assert!(mode == Mode::Status || revision > 0);
    let result = session(mode, prompt, revision)?;
    assert!(mode != Mode::Forget || result.is_none());
    assert!(mode != Mode::Reauthorize || result.is_some());
    Ok(result.map(|(identity, _, _)| identity))
}

#[derive(Default)]
pub struct Access {
    cached: Option<(AccessWindow, Github)>,
}

impl SignIn for Access {
    type Remote = Github;

    fn open(&mut self) -> Result<Github> {
        let (_guard, revision) = lock(false)?;
        if let Some((window, client)) = &self.cached
            && window.reusable(now()?, revision)
        {
            assert!(!window.reusable(u64::MAX, revision));
            return Ok(client.clone());
        }
        self.cached = None;
        let (_, client, window) =
            session(Mode::Status, |_, _| {}, revision)?.context("run symbiote connect github")?;
        self.cached = Some((window, client.clone()));
        Ok(client)
    }

    fn revision(&self) -> Result<u64> {
        let path = symbiote_dir()?.join(LOCK_FILE);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
            Ok(meta) => ensure!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "invalid GitHub sign-in revision"
            ),
            Err(err) => return Err(err.into()),
        }
        let mut file = File::open(&path)?;
        let mut bytes = [0; REVISION_BYTES];
        match file.metadata()?.len() {
            0 => Ok(0),
            8 => {
                file.read_exact(&mut bytes)?;
                Ok(u64::from_be_bytes(bytes))
            }
            _ => bail!("invalid GitHub sign-in revision"),
        }
    }
}

fn authorized(api: wire::Api, token: &str) -> Github {
    assert!(token.starts_with("ghu_"));
    assert!(token.bytes().all(|b| b.is_ascii_graphic()));
    Github {
        api,
        token: token.to_owned(),
    }
}

fn session(
    mode: Mode,
    prompt: impl FnOnce(&str, &str),
    revision: u64,
) -> Result<Option<(wire::Identity, Github, AccessWindow)>> {
    let vault = symbiote_dir()?.join(SESSION_FILE);
    if mode == Mode::Forget {
        store_forget(&vault)?;
        return Ok(None);
    }
    let previous = if mode == Mode::Reauthorize {
        None
    } else {
        load(&vault)?
    };
    assert!(mode != Mode::Reauthorize || previous.is_none());
    let api = wire::Api::new();
    let at = now()?;
    let action = match &previous {
        Some(saved) => saved.action(at).map_err(failure)?,
        None => Action::SignIn,
    };
    let (issued, grant) = match action {
        Action::Access(token) => {
            let window = previous
                .as_ref()
                .context("missing GitHub session")?
                .window(at, revision)
                .map_err(failure)?;
            assert!(mode != Mode::Reauthorize);
            assert!(window.reusable(at, revision));
            let identity = api.identity(token)?;
            let client = authorized(api, token);
            return Ok(Some((identity, client, window)));
        }
        Action::Refresh(refresh) => {
            assert!(previous.is_some());
            assert!(mode != Mode::Reauthorize);
            save(&vault, &Session::Refreshing)?;
            (
                now()?,
                api.refresh(refresh)
                    .context("could not renew GitHub access, reconnect")?,
            )
        }
        Action::SignIn if mode == Mode::Status => return Ok(None),
        Action::SignIn => api.authorize(prompt)?,
    };
    let session = Session::Active { issued, grant };
    assert!(mode != Mode::Status || matches!(action, Action::Refresh(_)));
    let at = now()?;
    let window = session.window(at, revision).map_err(failure)?;
    let Action::Access(token) = session.action(at).map_err(failure)? else {
        bail!("invalid GitHub grant");
    };
    if matches!(action, Action::Refresh(_)) {
        save(&vault, &session)?;
    }
    assert!(window.reusable(at, revision));
    assert!(!window.reusable(at, revision ^ 1));
    let identity = api.identity(token)?;
    if !matches!(action, Action::Refresh(_)) {
        save(&vault, &session)?;
    }
    let client = authorized(api, token);
    Ok(Some((identity, client, window)))
}
