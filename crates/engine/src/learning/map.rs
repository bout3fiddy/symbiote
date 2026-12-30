use crate::{PLACES_BYTES_MAX, Plan, Repo, journal::WINDOW_MAX, now_ms};
use anyhow::Result;
use std::collections::BTreeMap;

impl Repo {
    pub fn search_map(&self, plan: &Plan) -> Result<String> {
        let paths = plan.editable.keys().map(|path| {
            let folder = path.rfind('/').map(|at| &path[..=at]);
            (path.as_str(), (folder, 0u32))
        });
        let mut files = BTreeMap::from_iter(paths);
        assert_eq!(files.len(), plan.editable.len());
        assert!(!plan.base.branch.is_empty());
        let args = [
            "log",
            "-n64",
            "--no-merges",
            "--name-only",
            "--format=",
            "-z",
            &plan.base.head,
        ];
        let log = self.git(&args).unwrap_or_default();
        for path in log.split('\0') {
            if let Some((_, count)) = files.get_mut(path) {
                *count += 1;
            }
        }
        let params = (
            serde_json::to_string(&files)?,
            WINDOW_MAX,
            &plan.base.branch,
            now_ms()?,
        );
        let lines = self.read::<String>(include_str!("map.sql"), params)?;
        assert!(lines.len() as u64 <= WINDOW_MAX);
        let mut map = String::new();
        for line in lines {
            if map.len() + line.len() > PLACES_BYTES_MAX {
                break;
            }
            map.push_str(&line);
        }
        assert!(map.len() <= PLACES_BYTES_MAX);
        Ok(map)
    }
}
