//! The listed files that a tool looks for by their names alone, such as its settings.

use super::{Files, Kind};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

/// What one look found, by the tool that asked.
#[derive(Default)]
pub(super) struct Named(Mutex<BTreeMap<&'static str, Arc<[String]>>>);

impl Files {
    /// The path of every file on disk with a name that `takes` accepts, from the checkout's top.
    /// Every target of one `tool` asks the same, so the list is searched once for all of them.
    pub fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]> {
        let mut found = self.named.0.lock().unwrap_or_else(PoisonError::into_inner);
        let search = || {
            let name = |path: &str| takes(path.rsplit_once('/').map_or(path, |(_, name)| name));
            let gone = Some(Kind::Absent);
            let rows = self.table.rows();
            let rows = rows.filter(|(path, seen)| name(path) && seen.map(|seen| seen.kind) != gone);
            rows.map(|(path, _)| path.to_owned()).collect()
        };
        Arc::clone(found.entry(tool).or_insert_with(search))
    }
}
