//! A watch sees reads at their real names. An ignored alias therefore
//! needs a key even where its neighbours can be left to the watch.

use super::{Walk, is_link, known};
use crate::files::Stop;
use crate::files::ignored::observed::resolved;
use crate::files::stamp::{Stamp, refused, sealed};
use fastgate_base::fs::{file, link};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Walk<'_> {
    pub(in crate::files::ignored) fn omit(&mut self, path: &str) -> Result<(), Stop> {
        if !self.globs.scoped() || self.output(path) {
            return Ok(());
        }
        self.leave_out(path)
    }

    /// Leaves out a listed entry whose output proof, worked out for its own type, found none. Asked
    /// as a folder, as [`Self::omit`] asks, a file can differ in one way only: a `.fastignore` rule
    /// for folders that the config does not lift.
    pub(super) fn omit_listed(&mut self, path: &str, folder: bool) -> Result<(), Stop> {
        let rules = &self.look.exclude;
        let excluded = || rules.skips(path.as_ref(), true) && !self.globs.lifts(path, true, rules);
        if !self.globs.scoped() || !folder && excluded() {
            return Ok(());
        }
        self.leave_out(path)
    }

    /// Leaves out the entry at `path`, asking the disk now whether it is a link.
    pub(super) fn leave_out(&mut self, path: &str) -> Result<(), Stop> {
        let full = self.look.root.join(path);
        if !is_link(&full) {
            self.uncovered.push(path.into());
        } else {
            let meta = full
                .metadata()
                .map_err(|_| refused(path, "has an unresolved link destination"))?;
            if meta.is_dir() {
                self.folder_links.insert(path.to_owned());
                self.unwatched.push(path.into());
            } else if meta.is_file() {
                let (chain, _) = self.chain(path, &full, false).ok_or_else(|| {
                    refused(
                        path,
                        "is a link across a test boundary or its chain could not be verified",
                    )
                })?;
                self.chains.insert(path.to_owned(), chain);
            } else {
                return Err(refused(path, "is a link across a test boundary"));
            }
        }
        Ok(())
    }

    /// Read descendants under the declared spelling, even when the real
    /// folder is excluded. Only follow a chain we can verify in this checkout.
    pub(super) fn trace_folder(&mut self, path: &str) -> Result<(), Stop> {
        let full = self.look.root.join(path);
        let (chain, real) = self
            .chain(path, &full, true)
            .ok_or_else(|| refused(path, "has a folder link that could not be verified"))?;
        self.resolved.insert(path.to_owned(), Some(real));
        self.chains.insert(path.to_owned(), chain);
        Ok(())
    }

    /// Check every hop, including directory links in the middle of the
    /// destination. Only the outer alias and final file are stamped by the
    /// ordinary file reader.
    pub(super) fn chain(
        &mut self,
        path: &str,
        full: &Path,
        declared: bool,
    ) -> Option<(Chain, PathBuf)> {
        let root = &self.look.root;
        let folder = self
            .folders
            .last()
            .filter(|folder| Path::new(path).starts_with(&folder.path));
        let local = |target: &Path| {
            declared
                || folder.is_some_and(|folder| target.starts_with(&folder.path))
                || fastgate_base::path::slashes(target).is_some_and(|name| self.globs.file(&name))
        };
        let mut route = read_route(root, &mut self.read_routes);
        let step = |at: &Path, link| !declared || route(at, link);
        let (chain, real) = Chain::trace(root, full, step, local)?;
        local(real.strip_prefix(root).ok()?).then_some((chain, real))
    }

    pub(super) fn leads_away(&mut self, link: &str, name: &str) -> bool {
        let real = self.resolve(link);
        real.is_some_and(|real| known(name).is_some() || !real.starts_with(&self.look.root))
    }

    /// The real path that the link at `link`, relative to the checkout's top, leads to, asked once.
    fn resolve(&mut self, link: &str) -> Option<PathBuf> {
        let ask = || resolved(self.look, link).ok().flatten();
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

// The written path covers everything up to the first link. A hop
// can jump over an excluded tree or lead to another link inside it.
// Collect those parents during resolution, before any cached result
// can hide them from a literal, folder or glob read.
fn read_route<'a>(
    root: &'a Path,
    routes: &'a mut BTreeSet<PathBuf>,
) -> impl FnMut(&Path, bool) -> bool + 'a {
    let mut linked = false;
    move |at, link| {
        let Ok(own) = at.strip_prefix(root) else {
            return false;
        };
        linked |= link;
        if linked
            && let Some(dir) = own.parent()
            && (!dir.as_os_str().is_empty() || link)
            && !routes.contains(dir)
        {
            routes.insert(dir.to_owned());
        }
        !fastgate_base::forbidden(own) && !own.starts_with(".git")
    }
}

/// Fold intermediate hops into the alias, never into the cached content of
/// the final file. Retargeting changes the key even between identical files.
/// Replacing a link with the same text changes only the in-run revision.
#[derive(Default)]
pub(in crate::files::ignored) struct Chain {
    texts: [u8; 32],
    revisions: [u8; 32],
}

impl Chain {
    /// The hops of the link at `path`, relative to `root`, wherever in the checkout they lie.
    pub(in crate::files::ignored) fn of(root: &Path, path: &str) -> Option<Self> {
        let (chain, _) = Self::trace(root, &root.join(path), |_, _| true, |_| true)?;
        Some(chain)
    }

    /// The hops between the link at `full` and what it leads to, when `takes` takes each of them.
    fn trace(
        root: &Path,
        full: &Path,
        step: impl FnMut(&Path, bool) -> bool,
        takes: impl Fn(&Path) -> bool,
    ) -> Option<(Self, PathBuf)> {
        let mut chain = Self::default();
        let real = link::trace_within(root, full, step, |at, meta, text| {
            if at == full {
                return true;
            }
            let Ok(id) = file::id_with_metadata(at, meta) else {
                return false;
            };
            let Ok(hop) = at.strip_prefix(root) else {
                return false;
            };
            if !takes(hop) {
                return false;
            }
            chain.add(hop, text, Stamp::new(meta, id));
            true
        })?;
        Some((chain, real))
    }

    fn add(&mut self, hop: &Path, text: &Path, stamp: Stamp) {
        self.texts = sealed(&[
            &self.texts,
            hop.as_os_str().as_encoded_bytes(),
            text.as_os_str().as_encoded_bytes(),
        ]);
        let bytes: Vec<_> = stamp
            .numbers()
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        self.revisions = sealed(&[&self.revisions, &bytes]);
    }

    pub(in crate::files::ignored) fn bind(
        self,
        name: &str,
        read: &mut super::super::output::Read,
    ) -> Result<(), Stop> {
        let lost = || refused(name, "changed during link resolution");
        let key = read.files.get_mut(name).ok_or_else(lost)?;
        let revision = read.revisions.get_mut(name).ok_or_else(lost)?;
        if self.texts != [0; 32] {
            *key = sealed(&[key, &self.texts]);
            *revision = sealed(&[revision, &self.revisions]);
        }
        Ok(())
    }
}
