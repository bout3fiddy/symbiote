use super::*;
use crate::git::scratch;
use crate::{keeps_tests, process};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use symbiote_core::Claim;

const DIFF_SECS: u64 = 60;

const PLAIN: &str = "new file mode 100644";
const SKIPS: [&str; 9] = [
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
        let files_max = plan.files_max(edit.bugs());
        assert!(files_max <= crate::learning::FILES_PER_REPAIR);
        if let Some(installed) = &plan.installed {
            let is_it = installed.edit == *edit;
            let files = is_it.then(|| installed.files.clone());
            return files.ok_or_else(|| "not the resolved update".into());
        }
        let mut edits = Edits::default();
        for change in &edit.edits {
            edits.apply(self, plan, change)?;
        }
        edits.validate(plan, edit.bugs())?;
        assert!(!edits.files.is_empty());
        assert!(edits.files.len() <= files_max);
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
        if files.len() > files_max {
            return Err(format!(
                "edit and the files taken back exceed max_files {files_max}"
            ));
        }
        Ok(files)
    }

    pub fn laid(&self, plan: &Plan, edit: &Edit) -> Result<Vec<Patch>, String> {
        assert!(!plan.base.head.is_empty());
        if edit.edits.is_empty() {
            return Err("edit changed no files".into());
        }
        let mut files: Vec<Patch> = vec![];
        let mut added = BTreeSet::new();
        for change in &edit.edits {
            let path = &change.path;
            if !safe_path(path) {
                return Err(format!("invalid path {path:.200}"));
            }
            if change.after.contains('\0') {
                return Err(format!("edit contains NUL for {path}"));
            }
            if files.iter().all(|file| file.path != *path) {
                let is_new = !self.path().join(path).try_exists().unwrap_or(false);
                let contents = if is_new {
                    added.insert(path.clone());
                    String::new()
                } else {
                    snapshot_source(self.path(), path)
                        .ok()
                        .filter(|source| !source.contains('\0') && source.len() <= SOURCE_BYTES_MAX)
                        .ok_or_else(|| format!("unreadable, binary or oversized file {path}"))?
                };
                let mode = plan.mode(path).unwrap_or_else(|_| "100644".to_owned());
                files.push(Patch {
                    path: path.clone(),
                    mode,
                    contents,
                });
            }
            let is_hardening = plan.hardening.contains_key(path)
                || plan.recipe.is_test(path)
                || added.contains(path);
            let file = files.iter_mut().find(|file| file.path == *path);
            let file = file.expect("an opened file");
            file.apply(change, is_hardening)?;
        }
        assert!(!files.is_empty());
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
            let git = git_command(patched.path(), |git| {
                git.env("GIT_CEILING_DIRECTORIES", patched.path().join(".."))
                    .args(["apply", "--whitespace=nowarn"])
                    .args(how)
            });
            let said = text(git, patch.as_bytes().to_vec());
            said.context("the patch does not fit, git apply --check tells why")
        };
        let files = apply(&["--numstat"])?;
        apply(&[])?;
        let paths = files.lines().filter_map(|file| file.rsplit_once('\t'));
        let paths: BTreeSet<_> = paths.map(|(_, path)| path).collect();
        ensure!(
            paths.len() == files.lines().count(),
            "the patch names a file twice"
        );
        let read = |snapshot: &Self, path: &str| {
            let is_there = snapshot.path().join(path).try_exists()?;
            let source = is_there.then(|| snapshot_source(snapshot.path(), path));
            Ok::<_, anyhow::Error>(source.transpose()?.unwrap_or_default())
        };
        let parts: Vec<_> = patch.split("\ndiff --git ").collect();
        let edits = files.lines().enumerate().map(|(nr, file)| {
            let (_, path) = file.rsplit_once('\t').context("no file")?;
            let texts = (&*read(self, path)?, &*read(&patched, path)?);
            ensure!(texts.0 != texts.1, "{path} is new and empty");
            let part = parts.get(nr).copied().unwrap_or_default();
            let last = plan.hardening.contains_key(path);
            let last = last.then(|| at_end(path, texts)).flatten();
            let edits = last.map(|edit| vec![edit]);
            Ok(edits.unwrap_or_else(|| changes(path, texts, part)))
        });
        let edits = edits.collect::<Result<Vec<_>>>()?.concat();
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
        let titles = edit.tests();
        let mut choices = vec![];
        for (nr, title) in titles.iter().copied().enumerate() {
            let fits = |(at, file): (usize, &Patch)| {
                let touches = |part: &symbiote_core::pile::Part| {
                    let mut pieces = part.pieces.iter().filter_map(|at| edit.edits.get(*at));
                    pieces.any(|piece| piece.path == file.path)
                };
                (title.chars().count() <= TEST_NAME_CHARS_MAX
                    && edit.parts.get(nr).is_none_or(touches)
                    && plan.recipe.test_command(&file.path, Some(title)).is_some()
                    && file.contents.matches(title).count() == 1)
                    .then_some(at)
            };
            choices.push(files.iter().enumerate().filter_map(fits).collect());
        }
        let Some(found) = matching(&titles, &choices) else {
            return Err(format!(
                "no fix without its test: add one and name it in \"test\", exactly as in \
                 the code, with at most {TEST_NAME_CHARS_MAX} characters and once in its \
                 file. Give each bug a distinct file and title pair. Pick a test file that \
                 covers this code, or {own} if none does"
            ));
        };
        for (title, at) in titles.into_iter().zip(found) {
            assert!(plan.hardening.contains_key(&files[at].path));
            tests.push(claim(title, &files[at]));
        }
        tests.dedup();
        Ok(tests)
    }
}

fn matching(titles: &[&str], choices: &[Vec<usize>]) -> Option<Vec<usize>> {
    assert_eq!(titles.len(), choices.len());
    assert!(titles.len() <= symbiote_core::pile::LISTED_MAX);
    let mut found = vec![];
    for start in 0..titles.len() {
        let mut queue = std::collections::VecDeque::from([start]);
        let mut via = vec![None; start];
        let (mut bug, mut file) = 'search: loop {
            let bug = queue.pop_front()?;
            for &file in &choices[bug] {
                let taken = |nr: usize| found[nr] == file && titles[nr] == titles[bug];
                let Some(next) = (0..start).find(|&nr| taken(nr)) else {
                    break 'search (bug, file);
                };
                if via[next].is_none() {
                    via[next] = Some(bug);
                    queue.push_back(next);
                }
            }
        };
        while bug != start {
            std::mem::swap(&mut found[bug], &mut file);
            bug = via[bug].expect("an alternating path");
        }
        found.push(file);
    }
    Some(found)
}

pub(crate) fn skips(text: &str) -> usize {
    let count = SKIPS.iter().map(|skip| text.matches(skip).count()).sum();
    assert!(count <= text.len());
    assert!(!text.is_empty() || count == 0);
    count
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

fn is_closing(text: &str) -> bool {
    let is_closing = text
        .chars()
        .all(|sign| sign.is_whitespace() || "])};,".contains(sign));
    assert!(is_closing || !text.trim().is_empty());
    assert!(!is_closing || !text.contains('('));
    is_closing
}

fn at_end(path: &str, (source, patched): (&str, &str)) -> Option<FileEdit> {
    assert!(!path.is_empty());
    let ends = source
        .split_inclusive('\n')
        .rev()
        .scan(source.len(), |at, line| {
            *at -= line.len();
            is_closing(line).then_some(*at)
        });
    let edit = std::iter::once(source.len()).chain(ends).find_map(|at| {
        let (body, closing) = source.split_at(at);
        let after = patched.strip_prefix(body)?;
        let edit = FileEdit {
            path: path.to_owned(),
            before: closing.to_owned(),
            after: after.to_owned(),
        };
        (append(&edit, source) == patched).then_some(edit)
    });
    assert!(edit.iter().all(|edit| is_closing(&edit.before)));
    edit
}

fn append(edit: &FileEdit, source: &str) -> String {
    assert!(is_closing(&edit.before));
    let body = source.strip_suffix(&*edit.before);
    let body = body.expect("the file ends as the edit says");
    assert!(body.len() <= source.len());
    if !edit.before.is_empty() {
        return format!("{body}{}", edit.after);
    }
    let parts = [body.trim_end(), edit.after.trim()];
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join("\n\n") + "\n"
}

fn ranges(line: &str) -> Option<[Range<usize>; 2]> {
    let mut words = line.strip_prefix("@@ ")?.split(' ');
    let mut range = |sign| {
        let word = words.next()?.strip_prefix(sign)?;
        let (at, count) = word.split_once(',').unwrap_or((word, "1"));
        let (at, count) = (at.parse::<usize>().ok()?, count.parse::<usize>().ok()?);
        let start = at.checked_sub(usize::from(count > 0))?;
        Some(start..start + count)
    };
    let [from, to] = [range('-')?, range('+')?];
    assert!(from.start <= from.end);
    assert!(to.start <= to.end);
    Some([from, to])
}

fn changes(path: &str, (source, patched): (&str, &str), patch: &str) -> Vec<FileEdit> {
    let lines = [source, patched].map(|text| text.split_inclusive('\n').collect::<Vec<_>>());
    let whole = [0..lines[0].len(), 0..lines[1].len()];
    let hunks: Vec<_> = patch.lines().filter_map(ranges).collect();
    let is_fit = |edits: &Vec<FileEdit>| {
        let mut text = Ok(source.to_owned());
        for edit in edits {
            text = text.and_then(|text| replace(path, &text, &edit.before, &edit.after));
        }
        text.is_ok_and(|text| text == patched)
    };
    assert!(!path.is_empty());
    assert_ne!(source, patched, "a file without a change");
    let edits = [hunks, vec![whole]].into_iter().find_map(|hunks| {
        let edits = hunks.iter().enumerate().map(|(nr, hunk)| {
            let last = nr.checked_sub(1).map_or(0, |nr| hunks[nr][0].end);
            let next = hunks
                .get(nr + 1)
                .map_or(lines[0].len(), |next| next[0].start);
            let (before, after) = narrowed(source, &lines, hunk, last..next)?;
            let path = path.to_owned();
            Some(FileEdit {
                path,
                before,
                after,
            })
        });
        edits.collect::<Option<Vec<_>>>().filter(is_fit)
    });
    edits.unwrap_or_else(|| {
        vec![FileEdit {
            path: path.to_owned(),
            before: source.to_owned(),
            after: patched.to_owned(),
        }]
    })
}

pub(crate) fn lines_changed(path: &str, (old, new): (&str, &str)) -> Result<Vec<FileEdit>> {
    assert!(!path.is_empty());
    ensure!(old != new, "{path} did not change");
    let dir = scratch()?;
    fs::write(dir.path().join("old"), old)?;
    fs::write(dir.path().join("new"), new)?;
    let git = process::tool("git", |git| {
        git.current_dir(dir.path()).args(
            "diff --no-index --text --no-ext-diff --no-color -U0 --inter-hunk-context=0 old new"
                .split(' '),
        )
    });
    let ran = process::ended(git, vec![], [2 * EDIT_BYTES_MAX, 0], DIFF_SECS)?;
    ensure!(ran.code == 1, "cannot compare {path}");
    let edits = changes(path, (old, new), &String::from_utf8_lossy(&ran.head));
    let fits = |edit: &FileEdit| edit.before.len().max(edit.after.len()) <= EDIT_BYTES_MAX;
    ensure!(edits.iter().all(fits), "{path} cannot be changed in place");
    assert!(!edits.is_empty());
    Ok(edits)
}

fn narrowed(
    source: &str,
    [old, new]: &[Vec<&str>; 2],
    [from, to]: &[Range<usize>; 2],
    room: Range<usize>,
) -> Option<(String, String)> {
    let (was, is) = (old.get(from.clone())?, new.get(to.clone())?);
    let is_same = |(old, new): &(&&str, &&str)| old == new;
    let head = was.iter().zip(is).take_while(is_same).count();
    let rest = was[head..].iter().rev().zip(is[head..].iter().rev());
    let tail = rest.take_while(is_same).count();
    let own = [was, is].map(|lines| lines[head..lines.len() - tail].concat());
    let (first, last) = (from.start + head, from.end - tail);
    let above = first.checked_sub(room.start)?;
    let below = room.end.checked_sub(last)?;
    assert!(first <= last);
    assert!(room.end <= old.len());
    (0..=above.max(below)).find_map(|more| {
        let up = old[first - above.min(more)..first].concat();
        let down = old[last..last + below.min(more)].concat();
        let [before, after] = own.each_ref().map(|own| format!("{up}{own}{down}"));
        let is_one = !before.trim().is_empty() && places(source, &before).count() == 1;
        is_one.then_some((before, after))
    })
}

impl Patch {
    pub(crate) fn spans(&self, source: &str, edit: &Edit) -> Result<Vec<Range<usize>>> {
        assert!(!self.path.is_empty());
        let changes = edit
            .edits
            .iter()
            .filter(|e| e.path == self.path && !e.before.is_empty());
        let mut spans = vec![];
        for change in changes {
            let mut found = places(source, &change.before);
            let start = found.next().context("edit depends on another change")?;
            ensure!(found.next().is_none(), "ambiguous original range");
            spans.push(start..start + change.before.len());
        }
        assert!(spans.iter().all(|span| span.end <= source.len()));
        Ok(spans)
    }

    pub(crate) fn apply(&mut self, change: &FileEdit, hardening: bool) -> Result<(), String> {
        let path = &self.path;
        assert_eq!(*path, change.path);
        let is_last = is_closing(&change.before) && self.contents.ends_with(&change.before);
        self.contents = if is_last && hardening {
            append(change, &self.contents)
        } else {
            replace(path, &self.contents, &change.before, &change.after)?
        };
        if self.contents.trim().is_empty() || self.contents.len() > SOURCE_BYTES_MAX {
            return Err(format!("resulting source empty or oversized for {path}"));
        }
        assert!(!self.contents.is_empty());
        Ok(())
    }
}

impl Edits {
    fn apply(&mut self, snapshot: &Snapshot, plan: &Plan, change: &FileEdit) -> Result<(), String> {
        let path = &change.path;
        let mode = plan.edit_mode(path);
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
        file.apply(change, plan.hardening.contains_key(path))
    }

    fn validate(&self, plan: &Plan, bugs: usize) -> Result<(), String> {
        let files = &self.files;
        let originals = &self.originals;
        if files.is_empty() {
            return Err("edit changed no files".into());
        }
        let files_max = plan.files_max(bugs);
        if files.len() > files_max {
            return Err(format!(
                "edit touches {} files, exceeding max_files {files_max}",
                files.len()
            ));
        }
        let is_fix = files.iter().any(|f| plan.repairable.contains_key(&f.path));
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
        let touched_max = room(HARDENING_FILES_MAX, bugs);
        let deleted_max = room(PROD_NET_DELETED_LINES_MAX, bugs);
        for file in files {
            let original = &originals[&file.path];
            if plan.hardening.contains_key(&file.path) {
                let is_named = plan.overruled.iter().any(|test| test.path == file.path);
                hardening_touched += usize::from(!is_named);
                if hardening_touched > touched_max {
                    return Err(format!(
                        "edit touches more than {touched_max} hardening files"
                    ));
                }
                check_hardening(file, original, plan, bugs)?;
            } else if nonempty(original).saturating_sub(nonempty(&file.contents)) > deleted_max {
                return Err(format!(
                    "edit deletes too many lines in {} (max {deleted_max} net \
                     deleted lines); fix the root cause without removing features",
                    file.path
                ));
            }
        }
        assert!(hardening_touched <= touched_max);
        assert!(hardening_touched <= files.len());
        self.check_growth(plan, room(PROD_NET_ADDED_LINES_MAX, bugs))
    }

    fn check_growth(&self, plan: &Plan, added_max: usize) -> Result<(), String> {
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
        if added > added_max {
            return Err(format!(
                "edit adds {added} lines net (max {added_max}); correct or call \
                 what exists instead of copying or rebuilding it"
            ));
        }
        Ok(())
    }
}

fn nonempty(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

fn check_hardening(file: &Patch, orig: &str, plan: &Plan, bugs: usize) -> Result<(), String> {
    let new_nonempty = nonempty(&file.contents);
    let orig_nonempty = nonempty(orig);
    let added_lines = new_nonempty.saturating_sub(orig_nonempty);
    let added_bytes = file.contents.len().saturating_sub(orig.len());
    let lines_max = room(HARDENING_ADDED_LINES_MAX, bugs);
    let bytes_max = room(HARDENING_ADDED_BYTES_MAX, bugs);
    if added_lines > lines_max || added_bytes > bytes_max {
        return Err(format!(
            "hardening edit in {} exceeds scope limit (max {lines_max} \
                     added lines / {bytes_max} bytes)",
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
    if skips(&file.contents) > skips(orig) {
        return Err(format!(
            "hardening edit in {} must not skip or filter tests",
            file.path
        ));
    }
    Ok(())
}

pub(crate) fn replace(
    path: &str,
    source: &str,
    before: &str,
    after: &str,
) -> Result<String, String> {
    if before.trim().is_empty() {
        return Err(format!("empty before substring for {path}"));
    }
    if before == after {
        return Err(format!("before and after are identical for {path}"));
    }
    let mut places = places(source, before);
    let first = places.next();
    let first = first.ok_or_else(|| format!("before substring not found in {path}"))?;
    if places.next().is_some() {
        return Err(format!("before substring matched multiple times in {path}"));
    }
    let end = first + before.len();
    if end < source.len() && !after.is_empty() && !after.ends_with('\n') {
        return Err(format!("the last line of {path} is no longer the last"));
    }
    let replaced = [&source[..first], after, &source[end..]].concat();
    assert_eq!(replaced.len(), source.len() - before.len() + after.len());
    assert!(replaced[first..].starts_with(after));
    Ok(replaced)
}

pub(crate) fn places<'a>(source: &'a str, lines: &'a str) -> impl Iterator<Item = usize> + 'a {
    assert!(!lines.is_empty());
    let ends = source.match_indices('\n').map(|(at, _)| at + 1);
    let starts = std::iter::once(0).chain(ends);
    starts.filter(move |at| {
        let rest = source[*at..].strip_prefix(lines);
        rest.is_some_and(|rest| lines.ends_with('\n') || rest.is_empty())
    })
}
