use crate::{PLACES_BYTES_MAX, Plan, Repo, journal::WINDOW_MAX};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};

const COMMITS_MAX: usize = 64;
const FOLDERS_MAX: usize = 16;
const PAIRS_MAX: usize = 16;
const INTERFACES_BYTES_MAX: usize = PLACES_BYTES_MAX / 4;
const _: () = {
    assert!(COMMITS_MAX > 0);
    assert!(FOLDERS_MAX >= 2);
    assert!(PAIRS_MAX > 0);
    assert!(INTERFACES_BYTES_MAX < PLACES_BYTES_MAX);
};

type Files<'a> = BTreeMap<&'a str, (Option<&'a str>, u32)>;
type Pairs<'a> = BTreeMap<(&'a str, &'a str), u32>;

fn history<'a>(log: &str, files: &mut Files<'a>) -> Pairs<'a> {
    let mut pairs = Pairs::new();
    let max_pairs = COMMITS_MAX * (FOLDERS_MAX * (FOLDERS_MAX - 1) / 2);
    for commit in log.split('\x1e') {
        let mut touched = BTreeSet::new();
        for raw in commit.split('\0') {
            let path = raw.strip_prefix('\n').unwrap_or(raw);
            if let Some((folder, count)) = files.get_mut(path) {
                *count += 1;
                if let Some(dir) = *folder {
                    touched.insert(dir);
                }
            }
        }
        if (2..=FOLDERS_MAX).contains(&touched.len()) {
            let dirs: Vec<_> = touched.into_iter().collect();
            for (at, first) in dirs.iter().enumerate() {
                for second in &dirs[at + 1..] {
                    *pairs.entry((*first, *second)).or_insert(0) += 1;
                }
            }
        }
    }
    assert!(pairs.len() <= max_pairs);
    assert!(pairs.keys().all(|(a, b)| a < b));
    pairs
}

fn pack(rows: &[(u8, String)]) -> String {
    let mut interfaces = String::new();
    for (_, line) in rows.iter().filter(|(kind, _)| *kind == 1) {
        if interfaces.len() + line.len() > INTERFACES_BYTES_MAX {
            break;
        }
        interfaces.push_str(line);
    }
    assert!(interfaces.len() <= INTERFACES_BYTES_MAX);
    let room = PLACES_BYTES_MAX - interfaces.len();
    let mut map = String::new();
    for (_, line) in rows.iter().filter(|(kind, _)| *kind == 0) {
        if map.len() + line.len() > room {
            break;
        }
        map.push_str(line);
    }
    map.push_str(&interfaces);
    assert!(map.len() <= PLACES_BYTES_MAX);
    map
}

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
            "--format=%x1e",
            "-z",
            &plan.base.head,
        ];
        let log = self.git(&args)?;
        let pairs: Vec<_> = history(&log, &mut files)
            .into_iter()
            .map(|((a, b), count)| (a, b, count))
            .collect();
        let db = self.moment(&plan.base.head)?;
        let returned = self.returned_in(&db)?;
        let params = (
            serde_json::to_string(&files)?,
            WINDOW_MAX,
            &plan.base.branch,
            serde_json::to_string(&returned)?,
            serde_json::to_string(&pairs)?,
            PAIRS_MAX as u64,
        );
        let rows = db.read::<(u8, String)>(include_str!("map.sql"), params)?;
        assert!(rows.len() as u64 <= WINDOW_MAX + PAIRS_MAX as u64);
        Ok(pack(&rows))
    }
}
