use super::{Guidance, Inventory, Plan, Repo, Result, SOURCE_BYTES_MAX, source};
use std::collections::BTreeMap;

pub(crate) const SPEC: &str = ".tla";
const ENDINGS: [&str; 2] = [".md", SPEC];
pub(crate) const CONFIGURATION: &str = "\n==== configuration ====\n";
const AND: char = '+';

pub(super) fn is_document(file: &super::File, guidance: &Guidance) -> bool {
    let path = file.path.as_str();
    assert!(!path.is_empty());
    ENDINGS.iter().any(|end| path.ends_with(end)) && source(file) && guidance.allows_document(path)
}

impl Inventory {
    pub fn documents(&self) -> BTreeMap<String, String> {
        let files = self.files.iter();
        let is_open = |file: &&super::File| {
            file.bytes <= SOURCE_BYTES_MAX && self.guidance.allows_document(&file.path)
        };
        let oids = files.filter(is_open).map(|f| (f.path.as_str(), &f.oid));
        let oids: BTreeMap<_, _> = oids.collect();
        let version = |file: &super::File| {
            let stem = file.path.strip_suffix(SPEC);
            let checked_by = stem.and_then(|stem| oids.get(&*format!("{stem}.cfg")));
            checked_by.map_or(file.oid.clone(), |by| format!("{}{AND}{by}", file.oid))
        };
        let files = self.files.iter();
        let documents = files.filter(|file| is_document(file, &self.guidance));
        let documents: BTreeMap<_, _> = documents.map(|f| (f.path.clone(), version(f))).collect();
        assert!(documents.len() <= oids.len());
        assert!(documents.values().all(|version| version.len() >= 40));
        documents
    }
}

impl Plan {
    pub(crate) fn oid(&self, path: &str) -> Option<&str> {
        assert!(!path.is_empty());
        let file = self.files.iter().find(|file| file.path == path);
        let oid = file.map(|file| file.oid.as_str());
        assert!(oid.is_none_or(|oid| oid.len() >= 40));
        oid
    }
}

impl Repo {
    pub(crate) fn document(&self, version: &str) -> Result<String> {
        let mut text = String::new();
        for oid in version.split(AND) {
            let blob = self.bytes(&["cat-file", "blob", oid], vec![], SOURCE_BYTES_MAX)?;
            if !text.is_empty() {
                text += CONFIGURATION;
            }
            text += &String::from_utf8_lossy(&blob).replace('\0', "");
        }
        assert!(!version.is_empty());
        assert!(text.len() <= 8 * SOURCE_BYTES_MAX);
        Ok(text)
    }
}
