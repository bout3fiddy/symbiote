use super::*;

const PRIOR_RULES_MAX: usize = 8;
const TOGETHER_MAX: usize = 11;
const IMPORT_WEIGHT: u64 = 27_720;
const TIES_BYTES_MAX: usize = 16 << 20;
const TIES_SECS: u64 = 5;
const FOLDER_STEMS: [&str; 3] = ["index", "mod", "__init__"];
const _: () = {
    let mut others = 1;
    while others <= TOGETHER_MAX {
        assert!(IMPORT_WEIGHT.is_multiple_of(others as u64));
        others += 1;
    }
};

impl Planning<'_> {
    pub(super) fn companions(
        &self,
        history: &History,
        primary: &String,
        targets: &[&File],
        advice: &mut Advice,
    ) -> Vec<Source> {
        assert!(targets.iter().any(|file| file.path == *primary));
        let is_near = |t: &&crate::Trace| t.run.target == *primary;
        for trace in history.landed.iter().filter(is_near) {
            if let Some(rule) = trace.rule_id()
                && !advice.prior_rules.contains(rule)
            {
                advice.prior_rules.push(rule.clone());
                if advice.prior_rules.len() == PRIOR_RULES_MAX {
                    break;
                }
            }
        }
        assert!(advice.prior_rules.len() <= PRIOR_RULES_MAX);
        if self.inventory.guidance.max_files == 1 {
            return vec![];
        }
        let known: BTreeSet<&str> = targets.iter().map(|file| file.path.as_str()).collect();
        let mut ties = BTreeMap::<String, u64>::new();
        self.changed_with(primary, &known, &mut ties);
        for path in self
            .uses(primary, &known)
            .into_iter()
            .chain(self.used_by(primary, &known))
        {
            *ties.entry(path).or_default() += IMPORT_WEIGHT;
        }
        assert!(!ties.contains_key(primary));
        assert!(ties.keys().all(|path| known.contains(path.as_str())));
        let tie = |file: &&File| ties.get(&file.path).copied();
        let mut near: Vec<_> = targets
            .iter()
            .copied()
            .filter(|file| tie(file).is_some())
            .collect();
        near.sort_by_key(|file| std::cmp::Reverse(tie(file)));
        near.truncate(self.inventory.guidance.max_files - 1);
        assert!(near.iter().all(|file| file.path != *primary));
        let source = |file: &File| Source {
            path: file.path.clone(),
            mode: file.mode.clone(),
        };
        near.into_iter().map(source).collect()
    }

    fn git(&self, args: &[&str]) -> String {
        assert!(!args.is_empty());
        let command = crate::git::command(&self.repo.root, |git| git.args(args));
        let bytes = crate::process::run(command, vec![], TIES_BYTES_MAX, TIES_SECS);
        let bytes = bytes.unwrap_or_default();
        assert!(bytes.len() <= TIES_BYTES_MAX);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn changed_with(
        &self,
        primary: &str,
        known: &BTreeSet<&str>,
        ties: &mut BTreeMap<String, u64>,
    ) {
        assert!(known.contains(primary));
        let which = ["--literal-pathspecs", "log", "-n64", "--no-merges"];
        let shape = ["--full-diff", "--name-only", "-z", "--format=%x01"];
        let place = [&*self.inventory.base.head, "--", primary];
        let log = self.git(&[&which[..], &shape, &place].concat());
        for commit in log.split('\u{1}') {
            let paths = commit
                .split(['\0', '\n'])
                .filter(|path| known.contains(path));
            let paths: BTreeSet<&str> = paths.filter(|path| *path != primary).collect();
            if (1..=TOGETHER_MAX).contains(&paths.len()) {
                let share = 3 * IMPORT_WEIGHT / paths.len() as u64;
                for path in paths {
                    *ties.entry(path.to_owned()).or_default() += share;
                }
            }
        }
        assert!(!ties.contains_key(primary));
    }

    fn uses(&self, primary: &str, known: &BTreeSet<&str>) -> Vec<String> {
        assert!(known.contains(primary));
        let blob = format!("{}:{primary}", self.inventory.base.head);
        let text = self.git(&["cat-file", "blob", &blob]);
        let used = local_imports(primary, &text, known, LINKS_MAX);
        assert!(used.iter().all(|path| path != primary));
        used
    }

    fn used_by(&self, primary: &str, known: &BTreeSet<&str>) -> Vec<String> {
        assert!(known.contains(primary));
        let path = Path::new(primary);
        let folder = path.parent().and_then(Path::file_name);
        let names = [path.file_stem(), folder].map(|name| name.and_then(|name| name.to_str()));
        let [stem, folder] = names.map(|name| name.unwrap_or(primary));
        let name = [stem, folder][usize::from(FOLDER_STEMS.contains(&stem))];
        let shape = [
            "grep",
            "-IwFz",
            "--no-line-number",
            "--no-column",
            "--no-color",
        ];
        let place = ["-e", stem, "-e", name, &*self.inventory.base.head];
        let found = self.git(&[&shape[..], &place].concat());
        let mut lines = BTreeMap::<&str, String>::new();
        for (place, line) in found.lines().filter_map(|line| line.split_once('\0')) {
            let path = place.split_once(':').map_or(place, |(_, path)| path);
            if path != primary && known.contains(path) {
                *lines.entry(path).or_default() += &format!("{line}\n");
            }
        }
        let is_user = |(path, text): &(&str, String)| {
            local_imports(path, text, known, LINKS_MAX)
                .iter()
                .any(|used| used == primary)
        };
        let users = lines.into_iter().filter(is_user);
        let users: Vec<_> = users.map(|(path, _)| path.to_owned()).collect();
        assert!(users.iter().all(|path| path != primary));
        users
    }
}
