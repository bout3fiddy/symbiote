use super::*;
use crate::{State, learning::History};

pub(super) struct Changes {
    pub(super) changed: BTreeSet<String>,
    pub(super) changed_break: BTreeSet<String>,
    pub(super) removed_checks: Option<Vec<String>>,
}

impl Changes {
    pub(super) fn load(
        repo: &Repo,
        state: &State,
        history: &History,
        inventory: &Inventory,
        runtime: Runtime,
        previous: &str,
    ) -> Result<Self> {
        let base = &inventory.base;
        let recent = repo.git(&[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "--name-only",
            "-z",
            &base.head,
        ])?;
        let mut changes = Self {
            changed: state.changes.iter().cloned().collect(),
            changed_break: state.changes_break.iter().cloned().collect(),
            removed_checks: None,
        };
        let current = format!("{}:{runtime:?}", base.head);
        if current == previous {
            return Ok(changes);
        }
        if let Some((head, _)) = previous
            .split_once(':')
            .filter(|(h, _)| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let range = format!("{head}..{}", base.head);
            if let Ok(revisions) = repo.git(&["rev-list", "--max-count=64", &range]) {
                let mut removed = Vec::new();
                let mut external = false;
                for sha in revisions
                    .lines()
                    .filter(|sha| !sha.is_empty() && !history.our_commits.contains(*sha))
                {
                    external = true;
                    changes.observe(repo, sha, inventory, runtime, &mut removed);
                }
                changes.removed_checks = external.then_some(removed);
            } else if let Ok(paths) = repo.git(&["diff", "--name-only", "-z", head, &base.head]) {
                changes.include(&paths);
            }
        } else if !history.our_commits.contains(&base.head) {
            changes
                .changed
                .extend(recent.split_terminator('\0').map(str::to_owned));
        }
        assert!(
            changes
                .removed_checks
                .as_ref()
                .is_none_or(|items| items.len() <= crate::state::REMOVED_CHECKS_MAX)
        );
        Ok(changes)
    }

    fn include(&mut self, paths: &str) {
        for path in paths.split_terminator('\0') {
            self.changed.insert(path.to_owned());
            self.changed_break.insert(path.to_owned());
        }
    }

    fn observe(
        &mut self,
        repo: &Repo,
        sha: &str,
        inventory: &Inventory,
        runtime: Runtime,
        removed: &mut Vec<String>,
    ) {
        let guidance = &inventory.guidance;
        if let Ok(diff) = repo.git(&[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "--no-renames",
            "--name-only",
            "-z",
            sha,
        ]) {
            self.include(&diff);
        }
        if let Ok(numstat) = repo.git(&[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "--no-renames",
            "--numstat",
            sha,
        ]) {
            for line in numstat.lines() {
                let mut parts = line.splitn(3, '\t');
                let _added = parts.next();
                let deleted = parts
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                if let Some(p) = parts.next()
                    && deleted > 0
                    && (runtime.is_test(p) || guidance.is_hardening(p) || p.ends_with(".tla"))
                    && !removed.iter().any(|r| r == p)
                    && removed.len() < crate::state::REMOVED_CHECKS_MAX
                {
                    removed.push(p.to_owned());
                }
            }
        }
        assert!(removed.len() <= crate::state::REMOVED_CHECKS_MAX);
    }

    pub(super) fn excerpt(repo: &Repo, head: &str, path: &str) -> Option<String> {
        assert!(matches!(head.len(), 40 | 64));
        let log = [
            "log",
            "-n8",
            "-p",
            "--no-textconv",
            "--no-ext-diff",
            "--diff-filter=M",
            "--format=%s",
        ];
        let diff = repo.git(&[&log[..], &[head, "--", path]].concat()).ok()?;
        let diff = diff.trim();
        let mut len = CHANGE_DIFF_BYTES_MAX.min(diff.len());
        while !diff.is_char_boundary(len) {
            len -= 1;
        }
        assert!(len <= CHANGE_DIFF_BYTES_MAX);
        assert!(len == diff.len() || len + 4 > CHANGE_DIFF_BYTES_MAX);
        (len > 0).then(|| diff[..len].to_owned())
    }
}
