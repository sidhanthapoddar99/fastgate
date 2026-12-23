//! Which paths no target of the config reads: `.fastignore` leaves them out, and nothing that the
//! config says brings them back.

use super::Listing;
use crate::Unkeyable;
use crate::files::ignored::{Globs, Wanted};
use fastgate_workspace::config::FastIgnore;
use std::path::PathBuf;

/// The paths that `.fastignore` leaves out for every target. What one target takes back with a
/// read of its own is an input of that target, so it is not among them.
pub struct LeftOut {
    rules: FastIgnore,
    globs: Globs,
}

impl LeftOut {
    pub fn has(&self, path: &str, folder: bool) -> bool {
        self.rules.skips(path.as_ref(), folder) && !self.globs.lifts(path, folder, &self.rules)
    }
}

impl Listing<'_> {
    /// What this moment's look leaves out for all targets together, because they share the answers
    /// that a tool gave.
    pub fn left_out(&self) -> Result<LeftOut, Unkeyable> {
        let place = &self.place;
        let model = place.compiled.model();
        let leads = place.compiled.leads();
        let led = model.targets.keys().filter_map(|name| leads.to(name));
        let suites = leads.suites().iter().flat_map(|suite| &suite.reads);
        let named = led.flat_map(|led| led.globs()).chain(suites).cloned();
        let links = super::linked(self);
        let wanted = Wanted {
            project: PathBuf::from(&place.repo.prefix),
            reads: named.collect(),
            whole: links.iter().map(|(_, folder)| folder.clone()).collect(),
            ..Wanted::default()
        };
        Ok(LeftOut {
            rules: self.files().exclusions().clone(),
            globs: Globs::of(&wanted, None)?,
        })
    }
}
