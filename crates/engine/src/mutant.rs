#![forbid(unsafe_code)]

use crate::{Repo, learning::bounded, state::atomic};
use anyhow::Result;

const MUTANTS_MAX: usize = 128;
const SIM_LEDGER_BYTES_MAX: usize = 65536;
const _: () = assert!(MUTANTS_MAX * 43 < SIM_LEDGER_BYTES_MAX);

pub fn normalized_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    assert!(out.len() <= text.len().saturating_add(1));
    assert!(out.is_empty() || out.ends_with('\n'));
    out
}

impl Repo {
    pub fn record_simulation_mutant(&self, sha: &str) -> Result<()> {
        if !(sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Ok(());
        }
        let path = self.state_dir.join("simulation.json");
        if !path.try_exists()? || !path.symlink_metadata()?.is_file() {
            return Ok(());
        }
        let raw = bounded(&path, SIM_LEDGER_BYTES_MAX)?;
        let mut doc: serde_json::Value = serde_json::from_slice(&raw)?;
        let roots = doc["support_roots"].as_array().cloned().unwrap_or_default();
        let parent = format!("{sha}^");
        let files = self.git(&["diff", "--no-renames", "--name-only", "-z", &parent, sha])?;
        let is_covered = files.split_terminator('\0').any(|file| {
            let mut roots = roots.iter().filter_map(serde_json::Value::as_str);
            roots.any(|root| root.ends_with('/') && file.starts_with(root))
        });
        if !roots.is_empty() && !is_covered {
            return Ok(());
        }
        let Some(obj) = doc.as_object_mut() else {
            return Ok(());
        };
        let entry = obj
            .entry("mutants".to_owned())
            .or_insert_with(|| serde_json::json!([]));
        let Some(list) = entry.as_array_mut() else {
            return Ok(());
        };
        if list.iter().any(|v| v.as_str() == Some(sha)) {
            return Ok(());
        }
        list.push(serde_json::Value::String(sha.to_owned()));
        while list.len() > MUTANTS_MAX {
            list.remove(0);
        }
        assert!(list.len() <= MUTANTS_MAX);
        assert_eq!(list.last().and_then(|v| v.as_str()), Some(sha));
        let bytes = serde_json::to_vec(&doc)?;
        if bytes.len() <= SIM_LEDGER_BYTES_MAX {
            atomic(&self.state_dir, "simulation.json", &bytes)?;
        }
        Ok(())
    }
}
