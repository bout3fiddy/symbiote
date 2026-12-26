use super::*;
use crate::keeps_tests;
use std::collections::BTreeMap;
use symbiote_core::Claim;

const TEST_NAME_CHARS_MAX: usize = 80;
const PLAIN: &str = "new file mode 100644";
const ODD: [&str; 4] = [
    "old mode ",
    "new file mode ",
    "GIT binary patch",
    "Binary files ",
];

#[derive(Default)]
struct Edits {
    originals: BTreeMap<String, String>,
    files: Vec<Patch>,
}

impl Snapshot {
    pub fn try_patched(&self, plan: &Plan, edit: &Edit) -> Result<Vec<Patch>, String> {
        assert!(plan.files_max() <= crate::learning::FILES_PER_REPAIR);
        let mut edits = Edits::default();
        for change in &edit.edits {
            edits.apply(self, plan, change)?;
        }
        edits.validate(plan)?;
        assert!(!edits.files.is_empty());
        assert!(edits.files.len() <= plan.files_max());
        assert_eq!(edits.files.len(), edits.originals.len());
        assert!(
            edits
                .files
                .iter()
                .all(|f| f.contents.len() <= SOURCE_BYTES_MAX)
        );
        let mut files = edits.files;
        for undone in &self.undone {
            if files.iter().all(|file| file.path != undone.path) {
                files.push(undone.clone());
            }
        }
        if files.len() > plan.files_max() {
            let max = plan.files_max();
            return Err(format!(
                "edit and the files taken back exceed max_files {max}"
            ));
        }
        Ok(files)
    }

    pub(crate) fn changed(&self, patches: &[Patch]) -> Vec<String> {
        let is_own = |patch: &&Patch| self.undone.iter().all(|undone| undone.path != patch.path);
        let own = patches.iter().filter(is_own);
        let own: Vec<_> = own.map(|patch| patch.path.clone()).collect();
        assert!(!own.is_empty());
        assert!(self.undone.is_empty() || own.len() < patches.len());
        own
    }

    pub fn edits(&self, plan: &Plan, patch: &str) -> Result<Vec<FileEdit>> {
        only_text(patch)?;
        let patched = self.twin(plan)?;
        let apply = |how: &[&str]| {
            let mut git = git_command(patched.path());
            let git = git.env("GIT_CEILING_DIRECTORIES", patched.path().join(".."));
            let git = git.args(["apply", "--whitespace=nowarn"]).args(how);
            let said = text(git, patch.as_bytes().to_vec());
            said.context("the patch does not fit, git apply --check tells why")
        };
        let files = apply(&["--numstat"])?;
        apply(&[])?;
        let read = |snapshot: &Self, path: &str| {
            let is_there = snapshot.path().join(path).try_exists()?;
            let source = is_there.then(|| snapshot_source(snapshot.path(), path));
            Ok::<_, anyhow::Error>(source.transpose()?.unwrap_or_default())
        };
        let edits = files.lines().map(|file| {
            let (_, path) = file.rsplit_once('\t').context("no file")?;
            Ok(narrowed(path, &read(self, path)?, &read(&patched, path)?))
        });
        let edits = edits.collect::<Result<Vec<_>>>()?;
        assert!(!edits.is_empty());
        assert!(edits.iter().all(|edit| !edit.path.is_empty()));
        Ok(edits)
    }

    pub fn kept_tests(&self, plan: &Plan, edit: &Edit) -> Result<Vec<Claim>, String> {
        let files = self.try_patched(plan, edit)?;
        let claim = |title: &str, test: &Patch| Claim {
            title: title.to_owned(),
            probe: test.contents.clone(),
            existing: Some(test.path.clone()),
            ..Claim::default()
        };
        let overruled = plan.overruled.iter().filter_map(|test| {
            let file = files.iter().find(|file| file.path == test.path)?;
            let folder = test
                .path
                .rfind('/')
                .filter(|_| plan.closed.contains(&test.path));
            let run = &test.path[folder.map_or(0, |end| end + 1)..];
            let is_run = plan.recipe.test_command(run, None).is_some();
            (is_run && !file.contents.contains(&test.text)).then(|| claim(&test.name, file))
        });
        let mut tests: Vec<_> = overruled.collect();
        let Ok(own) = &plan.kept_test else {
            return Ok(tests);
        };
        let title = edit.test.clone().unwrap_or_default();
        let is_kept = |file: &Patch| {
            plan.recipe.test_command(&file.path, Some(&title)).is_some()
                && file.contents.matches(&title).count() == 1
        };
        let is_short = title.chars().count() <= TEST_NAME_CHARS_MAX;
        let test = files.iter().find(|file| is_kept(file));
        let Some(test) = test.filter(|_| is_short) else {
            return Err(format!(
                "no fix without its test: add one and name it in \"test\", exactly as in the \
                 code, with at most {TEST_NAME_CHARS_MAX} characters and once in its file. It \
                 belongs in the test file that covers this code, or in {own} if none does"
            ));
        };
        assert!(plan.hardening.contains_key(&test.path));
        tests.push(claim(&title, test));
        tests.dedup();
        Ok(tests)
    }
}

fn only_text(patch: &str) -> Result<()> {
    assert!(ODD.iter().all(|odd| !odd.is_empty()));
    assert!(ODD.iter().any(|odd| PLAIN.starts_with(odd)));
    let mut file = "";
    for line in patch.lines() {
        file = line.strip_prefix("diff --git ").unwrap_or(file);
        let is_odd = ODD.iter().any(|odd| line.starts_with(odd)) && line != PLAIN;
        ensure!(
            !is_odd,
            "{file:.200}: {line:.80}. A fix changes text in files and keeps their mode"
        );
    }
    Ok(())
}

fn narrowed(path: &str, source: &str, patched: &str) -> FileEdit {
    let [old, new] = [source, patched].map(|text| text.split_inclusive('\n').collect::<Vec<_>>());
    let is_same = |(old, new): &(&&str, &&str)| old == new;
    let head = old.iter().zip(&new).take_while(is_same).count();
    let rest = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = rest.take_while(is_same).count();
    let around = |lines: &[&str], more: usize| {
        lines[head.saturating_sub(more)..lines.len() - tail.saturating_sub(more)].concat()
    };
    let is_one = |more: &usize| {
        let before = around(&old, *more);
        !before.trim().is_empty() && source.find(&before) == source.rfind(&before)
    };
    let more = (0..old.len()).find(is_one).unwrap_or(old.len());
    let (before, after) = (around(&old, more), around(&new, more));
    assert!(source.contains(&before));
    assert!(patched.contains(&after));
    FileEdit {
        path: path.to_owned(),
        before,
        after,
    }
}

impl Edits {
    fn apply(&mut self, snapshot: &Snapshot, plan: &Plan, change: &FileEdit) -> Result<(), String> {
        let path = &change.path;
        let mode = plan.editable.get(path).or_else(|| plan.hardening.get(path));
        let mode =
            mode.ok_or_else(|| format!("{path:.200} is not an editable or hardening path"))?;
        if !self.originals.contains_key(path) {
            let is_new = plan.hardening.contains_key(path) && !snapshot.path().join(path).exists();
            let contents = snapshot_source(snapshot.path(), path)
                .ok()
                .or(is_new.then(String::new))
                .filter(|source| !source.contains('\0') && source.len() <= SOURCE_BYTES_MAX)
                .ok_or_else(|| format!("unreadable, binary or oversized file {path}"))?;
            self.originals.insert(path.clone(), contents.clone());
            self.files.push(Patch {
                path: path.clone(),
                mode: mode.clone(),
                contents,
            });
        }
        if change.before.len().max(change.after.len()) > EDIT_BYTES_MAX
            || change.after.contains('\0')
        {
            return Err(format!(
                "edit exceeds size limit or contains NUL for {path}"
            ));
        }
        assert_eq!(self.files.len(), self.originals.len());
        let file = self.files.iter_mut().find(|file| file.path == *path);
        let file = file.expect("an opened file");
        file.contents = if change.before.is_empty() && plan.hardening.contains_key(path) {
            let parts = [file.contents.trim_end(), change.after.trim()];
            let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
            parts.join("\n\n") + "\n"
        } else {
            replace(path, &file.contents, &change.before, &change.after)?
        };
        if file.contents.trim().is_empty() || file.contents.len() > SOURCE_BYTES_MAX {
            return Err(format!("resulting source empty or oversized for {path}"));
        }
        assert!(!file.contents.is_empty());
        Ok(())
    }

    fn validate(&self, plan: &Plan) -> Result<(), String> {
        let files = &self.files;
        let originals = &self.originals;
        if files.is_empty() {
            return Err("edit changed no files".into());
        }
        if files.len() > plan.files_max() {
            return Err(format!(
                "edit touches {} files, exceeding max_files {}",
                files.len(),
                plan.files_max()
            ));
        }
        let is_fix = files.iter().any(|f| plan.editable.contains_key(&f.path));
        if is_fix && plan.undo.is_some() {
            return Err("the merged fix stays as it is: answer with its test alone".into());
        }
        if !is_fix && plan.undo.is_none() {
            return Err("edit must modify at least one eligible production file".into());
        }
        if files.iter().any(|f| {
            originals
                .get(&f.path)
                .is_none_or(|orig| orig == &f.contents)
        }) {
            return Err("edit produced no net change".into());
        }
        let mut hardening_touched = 0usize;
        for file in files {
            let original = &originals[&file.path];
            if plan.hardening.contains_key(&file.path) {
                let is_named = plan.overruled.iter().any(|test| test.path == file.path);
                hardening_touched += usize::from(!is_named);
                if hardening_touched > HARDENING_FILES_MAX {
                    return Err(format!(
                        "edit touches more than {HARDENING_FILES_MAX} hardening files"
                    ));
                }
                check_hardening(file, original, plan)?;
            } else if nonempty(original).saturating_sub(nonempty(&file.contents))
                > PROD_NET_DELETED_LINES_MAX
            {
                return Err(format!(
                    "edit deletes too many lines in {} (max {PROD_NET_DELETED_LINES_MAX} net \
                     deleted lines); fix the root cause without removing features",
                    file.path
                ));
            }
        }
        assert!(hardening_touched <= HARDENING_FILES_MAX);
        assert!(hardening_touched <= files.len());
        self.check_growth(plan)
    }

    fn check_growth(&self, plan: &Plan) -> Result<(), String> {
        assert!(!self.files.is_empty());
        assert_eq!(self.files.len(), self.originals.len());
        let files = self.files.iter();
        let fixed = files.filter(|file| !plan.hardening.contains_key(&file.path));
        let (before, after) = fixed.fold((0, 0), |(before, after), file| {
            let original = &self.originals[&file.path];
            (
                before + nonempty(original),
                after + nonempty(&file.contents),
            )
        });
        let added = after.saturating_sub(before);
        if added > PROD_NET_ADDED_LINES_MAX {
            return Err(format!(
                "edit adds {added} lines net (max {PROD_NET_ADDED_LINES_MAX}); correct or call \
                 what exists instead of copying or rebuilding it"
            ));
        }
        Ok(())
    }
}

fn nonempty(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

fn check_hardening(file: &Patch, orig: &str, plan: &Plan) -> Result<(), String> {
    let new_nonempty = nonempty(&file.contents);
    let orig_nonempty = nonempty(orig);
    let added_lines = new_nonempty.saturating_sub(orig_nonempty);
    let added_bytes = file.contents.len().saturating_sub(orig.len());
    if added_lines > HARDENING_ADDED_LINES_MAX || added_bytes > HARDENING_ADDED_BYTES_MAX {
        return Err(format!(
            "hardening edit in {} exceeds scope limit (max {HARDENING_ADDED_LINES_MAX} \
                     added lines / {HARDENING_ADDED_BYTES_MAX} bytes)",
            file.path
        ));
    }
    let is_open = !plan.closed.contains(&file.path);
    let is_added = added_lines > 0 || !plan.overruled.is_empty();
    if !is_added || !keeps_tests(&file.path, (orig, &file.contents), &plan.overruled, is_open) {
        return Err(format!(
            "hardening edit in {} must keep every line and add new ones after the last line \
                     of code, where only closing brackets may follow. Only a test in overruled is \
                     rewritten, in its place, and outside the policy's paths nothing else changes",
            file.path
        ));
    }
    let skip_tokens = [
        "test.skip(",
        "it.skip(",
        "describe.skip(",
        "test.only(",
        "it.only(",
        "describe.only(",
        "#[ignore]",
        "@pytest.mark.skip",
        "t.Skip(",
    ];
    if skip_tokens
        .iter()
        .any(|tok| file.contents.matches(tok).count() > orig.matches(tok).count())
    {
        return Err(format!(
            "hardening edit in {} must not skip or filter tests",
            file.path
        ));
    }
    Ok(())
}

fn replace(path: &str, source: &str, before: &str, after: &str) -> Result<String, String> {
    if source.len() > SOURCE_BYTES_MAX {
        return Err(format!("oversized original for {path}"));
    }
    if before.trim().is_empty() {
        return Err(format!("empty before substring for {path}"));
    }
    if before == after {
        return Err(format!("before and after are identical for {path}"));
    }
    if let Some(first) = source.find(before) {
        if source.rfind(before) != Some(first) {
            return Err(format!("before substring matched multiple times in {path}"));
        }
        let replaced = source.replacen(before, after, 1);
        assert_eq!(replaced.len(), source.len() - before.len() + after.len());
        assert!(replaced[first..].starts_with(after));
        Ok(replaced)
    } else {
        replace_lines(path, source, before, after)
    }
}

fn replace_lines(path: &str, source: &str, before: &str, after: &str) -> Result<String, String> {
    let src_lines: Vec<&str> = source.split_inclusive('\n').collect();
    let before_lines: Vec<&str> = before.lines().collect();
    if before_lines.is_empty() || before_lines.len() > src_lines.len() {
        return Err(format!("before substring not found in {path}"));
    }
    let mut matched_idx: Option<usize> = None;
    for start in 0..=src_lines.len() - before_lines.len() {
        let ok = before_lines
            .iter()
            .enumerate()
            .all(|(k, b)| src_lines[start + k].trim() == b.trim());
        if ok {
            if matched_idx.is_some() {
                return Err(format!("before substring matched multiple times in {path}"));
            }
            matched_idx = Some(start);
        }
    }
    let Some(start) = matched_idx else {
        return Err(format!("before substring not found in {path}"));
    };
    let byte_start: usize = src_lines[..start].iter().map(|s| s.len()).sum();
    let byte_len: usize = src_lines[start..start + before_lines.len()]
        .iter()
        .map(|s| s.len())
        .sum();
    assert!(byte_start + byte_len <= source.len());
    assert!(source.is_char_boundary(byte_start));
    assert!(source.is_char_boundary(byte_start + byte_len));
    let matched_slice = &source[byte_start..byte_start + byte_len];
    let trailing_nl = matched_slice.ends_with('\n') && !after.ends_with('\n');
    let bytes = source.len() - byte_len + after.len() + usize::from(trailing_nl);
    let mut rebuilt = String::with_capacity(bytes);
    rebuilt.push_str(&source[..byte_start]);
    rebuilt.push_str(after);
    if trailing_nl {
        rebuilt.push('\n');
    }
    rebuilt.push_str(&source[byte_start + byte_len..]);

    assert_eq!(rebuilt.len(), bytes);
    assert!(rebuilt.starts_with(&source[..byte_start]));
    assert!(rebuilt.ends_with(&source[byte_start + byte_len..]));
    Ok(rebuilt)
}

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
