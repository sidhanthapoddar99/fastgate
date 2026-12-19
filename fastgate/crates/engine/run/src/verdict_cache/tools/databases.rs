//! The state of each test database, asked of its broker once per database, round and look at the
//! checkout, however many targets name it. A later look asks again, because a run's commands may
//! have changed what builds the database, and so does every new round of looks (a lookup, a
//! confirmation, a publication), even at an unchanged checkout, because an image's tag can move
//! with no file changing.

use crate::database::Databases;
use fastgate_cache::files::Files;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

type Cell = Arc<OnceLock<Result<String, String>>>;

#[derive(Default)]
pub(in crate::verdict_cache) struct States {
    asked: Mutex<BTreeMap<String, (Arc<Files>, Cell)>>,
}

impl States {
    /// The state of the database `name` at the look `files`, which `by` tells. Two threads that ask
    /// at once wait for one answer.
    pub(in crate::verdict_cache) fn state(
        &self,
        name: &str,
        files: &Arc<Files>,
        by: Option<&dyn Databases>,
    ) -> Result<String, String> {
        let cell = {
            let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
            match asked.get(name) {
                Some((seen, cell)) if Arc::ptr_eq(seen, files) => Arc::clone(cell),
                _ => {
                    let cell = Cell::default();
                    let entry = (Arc::clone(files), Arc::clone(&cell));
                    asked.insert(name.to_owned(), entry);
                    cell
                }
            }
        };
        let ask = || match by {
            Some(by) => by.state(name),
            None => Err("this run serves no test database".to_owned()),
        };
        cell.get_or_init(ask).clone()
    }

    /// Forgets every answer, as a new round of looks begins.
    pub(in crate::verdict_cache) fn forget(&mut self) {
        self.asked
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

#[cfg(test)]
mod tests;
