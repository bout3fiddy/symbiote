use serde::Deserialize;
use serde_json::Value;
use symbiote_core::advisory::{AdvisoryInput, Affected, Event, LockedPackage, severity};

#[derive(Deserialize)]
pub struct Report {
    pub id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    details: String,
    withdrawn: Option<String>,
    #[serde(default)]
    affected: Vec<Entry>,
    #[serde(default)]
    database_specific: Value,
}

#[derive(Deserialize)]
struct Entry {
    package: Option<Named>,
    #[serde(default)]
    ranges: Vec<Range>,
    #[serde(default)]
    versions: Vec<String>,
    #[serde(default)]
    database_specific: Value,
}

#[derive(Deserialize)]
struct Named {
    ecosystem: String,
    name: String,
}

#[derive(Deserialize)]
struct Range {
    r#type: String,
    #[serde(default)]
    events: Vec<Value>,
}

impl Report {
    pub fn about(&self, package: &LockedPackage) -> Option<AdvisoryInput> {
        assert!(!package.name.is_empty());
        assert!(!package.ecosystem.is_empty());
        let is_about = |entry: &&Entry| entry.package.as_ref().is_some_and(|it| it.is(package));
        let entries: Vec<_> = self.affected.iter().filter(is_about).collect();
        let is_mere_notice = entries.iter().any(|entry| {
            let kind = entry.database_specific["informational"].as_str();
            !matches!(kind, None | Some("" | "unsound"))
        });
        if self.withdrawn.is_some() || is_mere_notice || self.id.is_empty() {
            return None;
        }
        let names = self.aliases.iter().chain([&self.id]);
        let word = self.database_specific["severity"].as_str();
        let summary = [&self.summary, &self.details][usize::from(self.summary.trim().is_empty())];
        Some(AdvisoryInput {
            names: names.filter(|name| !name.is_empty()).cloned().collect(),
            summary: summary.trim().to_owned(),
            severity: severity(&self.id, word),
            affected: entries.into_iter().flat_map(Entry::affected).collect(),
        })
    }
}

impl Named {
    fn is(&self, package: &LockedPackage) -> bool {
        assert!(!package.name.is_empty());
        let alike = |name: &str| name.to_ascii_lowercase().replace(['_', '.'], "-");
        let is_same = match package.ecosystem.as_str() {
            "PyPI" => alike(&self.name) == alike(&package.name),
            _ => self.name == package.name,
        };
        assert!(is_same || self.name != package.name);
        is_same && self.ecosystem.split(':').next() == Some(&package.ecosystem)
    }
}

impl Entry {
    fn affected(&self) -> Vec<Affected> {
        let events = |range: &Range| {
            let events = range.events.iter();
            let read = events.filter_map(|event| Event::deserialize(event).ok());
            Affected::Range(read.collect())
        };
        let ranges = self.ranges.iter().filter(|range| range.r#type != "GIT");
        let mut found: Vec<_> = ranges.map(events).collect();
        found.push(Affected::Versions(self.versions.clone()));
        assert!(!found.is_empty());
        assert!(found.len() <= self.ranges.len() + 1);
        found
    }
}
