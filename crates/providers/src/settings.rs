use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use std::path::Path;
use symbiote_engine::bounded;

const SETTINGS_BYTES_MAX: usize = 4096;

pub(crate) fn read<T: DeserializeOwned + Default>(home: &Path, name: &str) -> Result<T> {
    assert!(name.ends_with(".json"));
    let path = home.join(name);
    if !path.try_exists()? {
        return Ok(T::default());
    }
    ensure!(path.symlink_metadata()?.is_file(), "{name} must be a file");
    let raw = bounded(&path, SETTINGS_BYTES_MAX).with_context(|| format!("invalid {name}"))?;
    assert!(raw.len() <= SETTINGS_BYTES_MAX);
    serde_json::from_slice(&raw).with_context(|| format!("invalid {name}"))
}
