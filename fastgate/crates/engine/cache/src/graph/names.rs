//! The names in the lists of a result, such as the cases that it found.

use super::keeper::Keeper;
use super::numbers::Role;
use super::question::List;
use fastgate_base::secret::MASK;
use fastgate_graph::{Answer, Name, NameSet, RunGraph};
use std::collections::BTreeMap;

/// The most names that a comparison of two lists tells.
const TOLD: usize = 8;

impl Keeper {
    /// The names in `list`, each with its role. `None` when the graph was begun anew since, and when one
    /// of them is masked, because it does not say what it stood for.
    pub(super) fn names(&mut self, list: List) -> Answer<Option<Vec<(Role, String)>>> {
        if list.life != self.life {
            return Ok(None);
        }
        let mut names = Vec::new();
        for entry in self.graph.entries(list.names)? {
            let (_, text) = self.graph.text(entry.name)?;
            let text = String::from_utf8(text).ok();
            let text = text.filter(|text| !text.contains(MASK));
            let Some(name) = Role::found_of(entry.role).zip(text) else {
                return Ok(None);
            };
            names.push(name);
        }
        Ok(Some(names))
    }

    /// How the list `new` differs from `old`, a line for each name and at most [`TOLD`] of them.
    pub(super) fn others(&mut self, old: NameSet, new: NameSet) -> Answer<Vec<String>> {
        if old == new {
            return Ok(Vec::new());
        }
        let mut roles = |set| -> Answer<BTreeMap<Name, u8>> {
            let entries = self.graph.entries(set)?.into_iter();
            Ok(entries.map(|entry| (entry.name, entry.role)).collect())
        };
        let (old, new) = (roles(old)?, roles(new)?);
        let gone = old.keys().filter(|name| !new.contains_key(name));
        let gone = gone.map(|name| (*name, "is gone"));
        let come = new.iter().filter_map(|(name, role)| match old.get(name) {
            None => Some((*name, "is new")),
            Some(was) if was != role => Some((*name, "ended another way")),
            Some(_) => None,
        });
        let all: Vec<_> = come.chain(gone).collect();
        let mut told = Vec::new();
        for (name, how) in all.iter().take(TOLD) {
            let (_, text) = self.graph.text(*name)?;
            told.push(format!("`{}` {how}", String::from_utf8_lossy(&text)));
        }
        if all.len() > TOLD {
            told.push(format!("and {} more", all.len() - TOLD));
        }
        Ok(told)
    }
}
