mod delivery;
mod wire;
pub use delivery::Github;

use anyhow::{Context, Result, anyhow, bail, ensure};
use keyring::Entry;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use symbiote_core::device::{AccessWindow, Action, Failure, Session};

const CLIENT_ID: &str = "Iv23liCXMeNL1mQ90X8I";
const VAULT_BYTES_MAX: usize = 4096;
const RECONNECT: &str = "run symbiote connect github --reauthorize";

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

fn lock(change: bool) -> Result<(File, u64)> {
    let home = PathBuf::from(std::env::var_os("HOME").context("missing HOME")?);
    ensure!(home.is_absolute(), "expected an absolute home directory");
    let dir = home.join(".symbiote");
    fs::create_dir_all(&dir)?;
    let mut file = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join("github.lock"))?;
    file.try_lock()
        .context("another GitHub sign-in is in progress")?;
    let mut bytes = [0; 8];
    match file.metadata()?.len() {
        0 => (),
        8 => file.read_exact(&mut bytes)?,
        _ => bail!("invalid GitHub sign-in revision"),
    }
    let mut revision = u64::from_be_bytes(bytes);
    if change {
        revision = revision
            .checked_add(1)
            .context("sign-in revision exhausted")?;
        file.rewind()?;
        file.write_all(&revision.to_be_bytes())?;
        file.sync_all()?;
    }
    Ok((file, revision))
}

fn load(vault: &Entry) -> Result<Option<Session>> {
    match vault.get_secret() {
        Ok(data) => {
            ensure!(data.len() <= VAULT_BYTES_MAX, "oversized GitHub credential");
            serde_json::from_slice(&data)
                .map(Some)
                .map_err(|_| anyhow!("invalid GitHub credential, {RECONNECT}"))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => bail!("cannot read the OS credential store"),
    }
}

fn save(vault: &Entry, session: &Session) -> Result<()> {
    let data = serde_json::to_vec(session)?;
    ensure!(data.len() <= VAULT_BYTES_MAX, "oversized GitHub credential");
    vault
        .set_secret(&data)
        .map_err(|_| anyhow!("cannot save GitHub credential"))?;
    ensure!(
        vault.get_secret().is_ok_and(|stored| stored == data),
        "GitHub credential not saved"
    );
    Ok(())
}

pub fn connect(mode: Mode, prompt: impl FnOnce(&str, &str)) -> Result<Option<wire::Identity>> {
    let (_guard, revision) = lock(mode != Mode::Status)?;
    Ok(session(mode, prompt, revision)?.map(|(identity, _, _)| identity))
}

#[derive(Default)]
pub struct Access {
    cached: Option<(AccessWindow, Github)>,
}

impl Access {
    pub fn open(&mut self) -> Result<Github> {
        let (_guard, revision) = lock(false)?;
        if let Some((window, client)) = &self.cached
            && window.reusable(now()?, revision)
        {
            return Ok(client.clone());
        }
        self.cached = None;
        let (_, client, window) =
            session(Mode::Status, |_, _| {}, revision)?.context("run symbiote connect github")?;
        self.cached = Some((window, client.clone()));
        Ok(client)
    }
}

fn session(
    mode: Mode,
    prompt: impl FnOnce(&str, &str),
    revision: u64,
) -> Result<Option<(wire::Identity, Github, AccessWindow)>> {
    ensure!(
        cfg!(any(target_os = "macos", target_os = "linux")),
        "no native credential store"
    );
    let vault = Entry::new("symbiote.github.com", CLIENT_ID)
        .map_err(|_| anyhow!("cannot open the OS credential store"))?;
    if mode == Mode::Forget {
        match vault.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => return Ok(None),
            Err(_) => bail!("cannot remove local GitHub credential"),
        }
    }
    let previous = if mode == Mode::Reauthorize {
        None
    } else {
        load(&vault)?
    };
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
            return Ok(Some((
                api.identity(token)?,
                Github {
                    api,
                    token: token.to_owned(),
                },
                window,
            )));
        }
        Action::Refresh(refresh) => {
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
    let at = now()?;
    let window = session.window(at, revision).map_err(failure)?;
    let Action::Access(token) = session.action(at).map_err(failure)? else {
        bail!("invalid GitHub grant");
    };
    if matches!(action, Action::Refresh(_)) {
        save(&vault, &session)?;
    }
    let identity = api.identity(token)?;
    if !matches!(action, Action::Refresh(_)) {
        save(&vault, &session)?;
    }
    Ok(Some((
        identity,
        Github {
            api,
            token: token.to_owned(),
        },
        window,
    )))
}
