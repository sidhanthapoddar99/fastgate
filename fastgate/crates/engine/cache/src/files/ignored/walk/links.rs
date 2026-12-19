//! A watch sees reads at their real names. An ignored alias therefore
//! needs a key even where its neighbours can be left to the watch.

use super::{Walk, is_link, known};
use crate::files::Stop;
use crate::files::stamp::refused;
use std::path::{Path, PathBuf};

impl Walk<'_> {
    pub(in crate::files::ignored) fn omit(&mut self, path: &str) -> Result<(), Stop> {
        if !self.globs.scoped() || self.output(path) {
            return Ok(());
        }
        let full = self.look.root.join(path);
        if !is_link(&full) {
            self.uncovered.push(path.into());
        } else {
            let meta = full
                .metadata()
                .map_err(|_| refused(path, "has an unresolved link destination"))?;
            if meta.is_dir() {
                self.folder_links.push(path.to_owned());
                self.unwatched.push(path.into());
            } else if meta.is_file() && self.local_file(path, &full) {
                self.file_links.push(path.to_owned());
            } else {
                return Err(refused(path, "is a link across a test boundary"));
            }
        }
        Ok(())
    }

    /// Resolve every hop before testing containment. A narrow include can
    /// make us visit part of an otherwise omitted tree. A sibling in that
    /// same tree need not match the include to be a valid destination.
    fn local_file(&self, path: &str, full: &Path) -> bool {
        let Ok(real) = fastgate_base::path::canonical(full) else {
            return false;
        };
        let Ok(target) = real.strip_prefix(&self.look.root) else {
            return false;
        };
        let same_tree = self.folders.last().is_some_and(|folder| {
            Path::new(path).starts_with(&folder.path) && target.starts_with(&folder.path)
        });
        same_tree || fastgate_base::path::slashes(target).is_some_and(|name| self.globs.file(&name))
    }

    pub(super) fn leads_away(&mut self, link: &str, name: &str) -> bool {
        let real = self.resolve(link);
        real.is_some_and(|real| known(name).is_some() || !real.starts_with(&self.look.root))
    }

    /// The real path that the link at `link`, relative to the checkout's top, leads to, asked once.
    fn resolve(&mut self, link: &str) -> Option<PathBuf> {
        let root = &self.look.root;
        let ask = || fastgate_base::path::canonical(root.join(link)).ok();
        self.resolved
            .entry(link.to_owned())
            .or_insert_with(ask)
            .clone()
    }

    /// Each link to a folder that lies where the key looks, with the folder of the checkout that it
    /// leads to, both relative to the checkout's top. A link that leads out of the checkout or
    /// nowhere is not among them.
    pub(in crate::files::ignored) fn linked_folders(&mut self) -> Vec<(PathBuf, PathBuf)> {
        let mut linked = Vec::new();
        for link in self.folder_links.clone() {
            let real = self.resolve(&link);
            let inside = real
                .as_deref()
                .and_then(|real| real.strip_prefix(&self.look.root).ok());
            if let Some(folder) = inside {
                linked.push((PathBuf::from(&link), folder.to_owned()));
            }
        }
        linked
    }
}
