use super::*;

const PRIOR_RULES_MAX: usize = 8;

impl Planning<'_> {
    pub(super) fn companions(
        &self,
        primary: &String,
        targets: &[&File],
        advice: &mut Advice,
    ) -> Vec<Source> {
        let history = &self.history;
        let guidance = &self.inventory.guidance;
        let state = &self.state;
        let base = &self.inventory.base;
        for trace in history.landed.iter().filter(|t| t.run.target == *primary) {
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
        let mut related = std::collections::BTreeMap::<&str, usize>::new();
        for group in history.groups.iter().filter(|g| g.contains(primary)) {
            for p in group {
                *related.entry(p).or_default() += 1;
            }
        }
        let primary_text = self
            .repo
            .bytes(
                &["cat-file", "blob", &format!("{}:{primary}", base.head)],
                vec![],
                SOURCE_BYTES_MAX,
            )
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
        if let Some(seed) = state.sibling_seeds.iter().rev().find(|seed| {
            seed.source_target != *primary
                && (Path::new(primary).parent() == Path::new(&seed.source_target).parent()
                    || guidance.related(primary, &seed.source_target)
                    || related.contains_key(seed.source_target.as_str())
                    || primary_text.as_deref().is_some_and(|txt| {
                        seed.symbols
                            .iter()
                            .filter(|sym| txt.contains(sym.as_str()))
                            .count()
                            >= 2
                    }))
        }) {
            advice.sibling_seed = Some(seed.clone());
        }
        let imported: BTreeSet<String> = if guidance.max_files > 1 {
            let candidates: BTreeSet<&str> = targets.iter().map(|f| f.path.as_str()).collect();
            primary_text
                .as_deref()
                .map(|text| {
                    local_imports(primary, text, &candidates, IMPORTS_MAX)
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        self.related(primary, targets, advice.changed, &related, &imported)
    }

    fn related(
        &self,
        primary: &str,
        targets: &[&File],
        primary_changed: bool,
        related: &BTreeMap<&str, usize>,
        imported: &BTreeSet<String>,
    ) -> Vec<Source> {
        let guidance = &self.inventory.guidance;
        let Changes {
            changed,
            changed_break,
            ..
        } = &self.changes;
        assert!(imported.len() <= IMPORTS_MAX);
        assert!(!imported.contains(primary));
        let mut peers = Vec::new();
        let same_area = |file: &File| Path::new(&file.path).parent() == Path::new(primary).parent();

        let area_peers = guidance.area_peers(primary);
        if guidance.max_files > 1 {
            for file in targets {
                if file.path == primary {
                    continue;
                }
                let explicit = guidance.related(primary, &file.path)
                    || area_peers.contains(&file.path.as_str());
                let count = related.get(file.path.as_str()).copied().unwrap_or_default();
                let is_imported = imported.contains(&file.path);
                let rank = if explicit {
                    0u8
                } else if count > 0 {
                    1u8
                } else if is_imported {
                    2u8
                } else if same_area(file)
                    && primary_changed
                    && (changed.contains(file.path.as_str())
                        || changed_break.contains(file.path.as_str()))
                {
                    3u8
                } else {
                    continue;
                };
                peers.push((rank, std::cmp::Reverse(count), *file));
            }
        }
        peers.sort_by_key(|(rank, count, _)| (*rank, *count));
        assert!(
            peers
                .windows(2)
                .all(|p| (p[0].0, p[0].1) <= (p[1].0, p[1].1))
        );
        assert!(peers.len() < targets.len());
        assert!(peers.iter().all(|(_, _, f)| f.path != primary));
        peers
            .into_iter()
            .take(guidance.max_files - 1)
            .map(|(_, _, f)| Source {
                path: f.path.clone(),
                mode: f.mode.clone(),
            })
            .collect()
    }
}
