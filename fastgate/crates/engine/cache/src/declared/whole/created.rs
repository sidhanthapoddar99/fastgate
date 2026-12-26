//! The counted ignored paths that appeared during a run, each judged once: one that the config
//! says the run writes stands as the run left it, and any other is an input the run did not start
//! from, so the next look counts it.

use super::{Outputs, Whole};
use std::path::PathBuf;

/// What every counted ignored path that appeared during a run comes to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Created {
    /// Nothing appeared.
    #[default]
    Nothing,
    /// Each path that appeared is one the config says the run writes.
    Declared,
    /// At least one path that appeared is one that no line says the run writes.
    Undeclared,
    /// An undeclared input appeared in a folder missing from the starting inventory.
    NewFolder,
}

impl Whole {
    /// Judges each path of `created`, all that appeared during the run, and fills the lists of
    /// `out` that name them and its answer over all of them. A folder that counts by being there,
    /// whose entry ends with a slash, stands for nothing of its own when a path that appeared lies
    /// in it: that path is judged and named instead. Any other folder is judged as a path.
    pub(super) fn sort_created(&self, mut created: Vec<PathBuf>, out: &mut Outputs) {
        if created.is_empty() {
            return;
        }
        // In path order, what lies in a folder follows the folder at once.
        created.sort();
        let mut kind = Created::Declared;
        let mut new_folder: Option<PathBuf> = None;
        let mut paths = created.into_iter().peekable();
        while let Some(path) = paths.next() {
            let folder = path.to_str().is_some_and(|path| path.ends_with('/'));
            if folder && paths.peek().is_some_and(|next| next.starts_with(&path)) {
                if new_folder.as_ref().is_none_or(|dir| !path.starts_with(dir)) {
                    new_folder = Some(path);
                }
                continue;
            }
            match self.made.holds(&path) {
                true => out.appeared_written.add(path),
                false => {
                    if folder || new_folder.as_ref().is_some_and(|dir| path.starts_with(dir)) {
                        kind = Created::NewFolder;
                    } else if kind == Created::Declared {
                        kind = Created::Undeclared;
                    }
                    out.appeared.add(path);
                }
            }
        }
        out.created = kind;
    }
}
