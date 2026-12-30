use super::value::Mean;
use crate::Severity;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default)]
struct Returns {
    serious: Mean,
    usd: Mean,
}

impl Returns {
    fn add(&mut self, serious: f64, usd: f64, weight: f64) {
        assert!(serious >= 0.0);
        assert!(usd >= 0.0);
        self.serious.add(serious, weight);
        self.usd.add(usd, weight);
    }

    fn pooled(mut self, prior: Self) -> Self {
        assert!(prior.usd.value > 0.0);
        self.add(prior.serious.value, prior.usd.value, 1.0);
        assert_eq!(self.serious.weight, self.usd.weight);
        self
    }
}

#[derive(Default)]
pub struct Searches {
    all: Returns,
    harm: BTreeMap<Severity, Returns>,
    rules: BTreeMap<u64, Returns>,
    pairs: BTreeMap<u64, BTreeMap<String, Returns>>,
    folders: BTreeMap<String, Returns>,
    files: BTreeMap<String, Returns>,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

impl Searches {
    pub fn record(&mut self, rule: u64, harm: Severity, paths: &[String], serious: f64, usd: f64) {
        assert!(rule > 0);
        assert!(!paths.is_empty());
        self.all.add(serious, usd, 1.0);
        self.harm.entry(harm).or_default().add(serious, usd, 1.0);
        self.rules.entry(rule).or_default().add(serious, usd, 1.0);
        let share = 1.0 / paths.len() as f64;
        for path in paths {
            let group = self.folders.entry(folder(path).into()).or_default();
            group.add(serious, usd, share);
            let file = self.files.entry(path.clone()).or_default();
            file.add(serious, usd, share);
            let files = self.pairs.entry(rule).or_default();
            files
                .entry(path.clone())
                .or_default()
                .add(serious, usd, share);
        }
    }

    pub fn rate(&self, rule: u64, harm: Severity, paths: &[String]) -> f64 {
        assert!(rule > 0);
        if paths.is_empty() || self.all.usd.value == 0.0 || self.all.serious.value == 0.0 {
            return harm.worth();
        }
        let mut project = self.all;
        project.add(0.0, project.usd.value, 1.0);
        let prior = self
            .harm
            .get(&harm)
            .copied()
            .unwrap_or_default()
            .pooled(project);
        let mut near = Returns::default();
        let own = self.rules.get(&rule).copied().unwrap_or_default();
        let pairs = self.pairs.get(&rule);
        for path in paths {
            let group = self.folders.get(folder(path)).copied().unwrap_or_default();
            let file = self.files.get(path).copied().unwrap_or_default();
            let local = own.pooled(file.pooled(group.pooled(prior)));
            let pair = pairs.and_then(|files| files.get(path));
            let local = pair.copied().unwrap_or_default().pooled(local);
            near.add(local.serious.value, local.usd.value, 1.0);
        }
        let rate = near.serious.value / near.usd.value;
        assert!(rate.is_finite() && rate >= 0.0);
        rate
    }
}
