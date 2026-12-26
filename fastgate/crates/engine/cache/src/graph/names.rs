//! The names in the lists of a result, such as the cases that it found.

use super::keeper::Keeper;
use super::numbers::Role;
use super::question::List;
use fastgate_base::secret::MASK;
use fastgate_graph::{Answer, RunGraph};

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
}
