//! The folders that a tool fills, such as those of installed packages and of build output, into which
//! a read of the config looks.

use super::{Globs, Stop, Walk, refused};
use std::path::Path;

impl Walk<'_> {
    /// The globs that hold for `path`: those of the innermost open store around it, or all.
    pub(super) fn globs(&self, path: &str) -> &Globs {
        let around = |store: &&String| Path::new(path).starts_with(store);
        let store = self.stores.keys().rev().find(around);
        store.map_or(self.globs, |store| &self.stores[store])
    }

    /// Goes on in the store at `path` with the reads alone that spell it out.
    pub(super) fn open_store(&mut self, path: &str) -> Result<(), Stop> {
        let own = self.globs(path).within(path, self.wanted);
        if let Some(own) = own.map_err(|why| refused(path, &why.0))? {
            self.stores.insert(path.to_owned(), own);
        }
        Ok(())
    }
}
