use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Edits {
    originals: BTreeMap<String, String>,
    files: Vec<Patch>,
}

impl Snapshot {
    pub fn try_patched(&self, plan: &Plan, edit: &Edit) -> Result<Vec<Patch>, String> {
        if edit.companions.len() >= plan.max_files
            || plan.max_files > crate::learning::FILES_PER_REPAIR
        {
            return Err("invalid companion count or file limit".into());
        }
        let mut edits = Edits::default();
        edits.primary(self, plan, edit)?;
        for change in &edit.files {
            edits.catalog(self, plan, change)?;
        }
        edits.additional(plan, edit)?;
        edits.validate(plan)?;
        assert!(!edits.files.is_empty());
        assert!(edits.files.len() <= plan.max_files);
        assert_eq!(edits.files.len(), edits.originals.len());
        assert!(
            edits
                .files
                .iter()
                .all(|f| f.contents.len() <= SOURCE_BYTES_MAX)
        );
        assert!(
            edits
                .files
                .iter()
                .any(|f| plan.editable.contains_key(&f.path))
        );
        Ok(edits.files)
    }
}

impl Edits {
    fn primary(&mut self, snapshot: &Snapshot, plan: &Plan, edit: &Edit) -> Result<(), String> {
        assert!(self.files.is_empty());
        assert!(self.originals.is_empty());
        if edit.companions.len() > snapshot.companions.len() {
            return Err("too many companion edits".into());
        }
        if !edit.before.is_empty() || !edit.after.is_empty() {
            self.originals
                .insert(plan.target.clone(), snapshot.source.clone());
            self.files.push(Patch {
                path: plan.target.clone(),
                mode: plan.mode.clone(),
                contents: replace(&plan.target, &snapshot.source, &edit.before, &edit.after)?,
            });
        }
        let mut seen = BTreeSet::new();
        for change in &edit.companions {
            if !seen.insert(change.slot) {
                return Err(format!("duplicate companion slot {}", change.slot));
            }
            let i = change
                .slot
                .checked_sub(1)
                .ok_or_else(|| "companion slot must be >= 1".to_owned())?;
            let companion = snapshot
                .companions
                .get(i)
                .ok_or_else(|| format!("invalid companion slot {}", change.slot))?;
            let original = plan
                .companions
                .get(i)
                .ok_or_else(|| format!("invalid companion slot {}", change.slot))?;
            if companion.path != original.path || self.originals.contains_key(&original.path) {
                return Err(format!("mismatched companion slot {}", change.slot));
            }
            self.originals
                .insert(original.path.clone(), companion.source.clone());
            self.files.push(Patch {
                path: original.path.clone(),
                mode: original.mode.clone(),
                contents: replace(
                    &original.path,
                    &companion.source,
                    &change.before,
                    &change.after,
                )?,
            });
        }
        Ok(())
    }

    fn catalog(
        &mut self,
        snapshot: &Snapshot,
        plan: &Plan,
        change: &symbiote_core::FileEdit,
    ) -> Result<(), String> {
        let path = plan
            .context
            .get(change.catalog_slot)
            .ok_or_else(|| format!("catalog_slot {} out of range", change.catalog_slot))?;
        let (mode, additive_only) = if let Some(m) = plan.editable.get(path) {
            (m, false)
        } else if let Some(m) = plan.hardening.get(path) {
            (m, true)
        } else {
            return Err(format!(
                "catalog_slot {} ({path}) is not editable or hardening",
                change.catalog_slot
            ));
        };
        if additive_only && !symbiote_core::is_strictly_additive(&change.before, &change.after) {
            return Err(format!(
                "hardening edit in {path} must be strictly additive"
            ));
        }
        if let Some(existing) = self.files.iter_mut().find(|f| f.path == *path) {
            let updated = replace(path, &existing.contents, &change.before, &change.after)?;
            if additive_only
                && self
                    .originals
                    .get(path)
                    .is_none_or(|orig| !symbiote_core::is_strictly_additive(orig, &updated))
            {
                return Err(format!(
                    "hardening edit in {path} must be strictly additive"
                ));
            }
            existing.contents = updated;
        } else {
            if self.files.len() >= plan.max_files {
                return Err(format!("edit exceeds max_files {}", plan.max_files));
            }
            let raw = snapshot_source(snapshot.path(), path)
                .map_err(|_| format!("unreadable catalog file {path}"))?;
            if raw.contains('\0') || raw.len() > SOURCE_BYTES_MAX {
                return Err(format!("catalog file {path} binary or oversized"));
            }
            let updated = replace(path, &raw, &change.before, &change.after)?;
            if additive_only && !symbiote_core::is_strictly_additive(&raw, &updated) {
                return Err(format!(
                    "hardening edit in {path} must be strictly additive"
                ));
            }
            assert!(!self.originals.contains_key(path));
            self.originals.insert(path.clone(), raw);
            self.files.push(Patch {
                path: path.clone(),
                mode: mode.clone(),
                contents: updated,
            });
        }
        Ok(())
    }

    fn additional(&mut self, plan: &Plan, edit: &Edit) -> Result<(), String> {
        let count = self.files.len();
        for change in &edit.additional {
            let path = if change.slot == 0 {
                &plan.target
            } else {
                &plan
                    .companions
                    .get(change.slot - 1)
                    .ok_or_else(|| format!("invalid additional slot {}", change.slot))?
                    .path
            };
            let file = self
                .files
                .iter_mut()
                .find(|f| f.path == *path)
                .ok_or_else(|| format!("additional edit targets untouched file {path}"))?;
            assert!(self.originals.contains_key(path));
            file.contents = replace(path, &file.contents, &change.before, &change.after)?;
        }
        assert_eq!(self.files.len(), count);
        assert_eq!(self.files.len(), self.originals.len());
        Ok(())
    }

    fn validate(&self, plan: &Plan) -> Result<(), String> {
        let files = &self.files;
        let originals = &self.originals;
        if files.is_empty() {
            return Err("edit changed no files".into());
        }
        if files.len() > plan.max_files {
            return Err(format!(
                "edit touches {} files, exceeding max_files {}",
                files.len(),
                plan.max_files
            ));
        }
        if !files.iter().any(|f| plan.editable.contains_key(&f.path)) {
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
                hardening_touched += 1;
                if hardening_touched > HARDENING_FILES_MAX {
                    return Err(format!(
                        "edit touches more than {HARDENING_FILES_MAX} hardening files"
                    ));
                }
                check_hardening(file, original)?;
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
        Ok(())
    }
}

fn nonempty(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

fn check_hardening(file: &Patch, orig: &str) -> Result<(), String> {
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
    if !symbiote_core::is_strictly_additive(orig, &file.contents) {
        return Err(format!(
            "hardening edit in {} must be strictly additive",
            file.path
        ));
    }
    assert!(added_lines > 0);
    assert_eq!(new_nonempty, orig_nonempty + added_lines);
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
    if before.len().max(after.len()) > EDIT_BYTES_MAX || after.contains('\0') {
        return Err(format!(
            "edit exceeds size limit or contains NUL for {path}"
        ));
    }
    let out = if let Some(first) = source.find(before) {
        if source.rfind(before) != Some(first) {
            return Err(format!("before substring matched multiple times in {path}"));
        }
        let replaced = source.replacen(before, after, 1);
        assert_eq!(replaced.len(), source.len() - before.len() + after.len());
        assert!(replaced[first..].starts_with(after));
        replaced
    } else {
        replace_lines(path, source, before, after)?
    };
    if out.trim().is_empty() || out.len() > SOURCE_BYTES_MAX {
        return Err(format!("resulting source empty or oversized for {path}"));
    }
    Ok(out)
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
