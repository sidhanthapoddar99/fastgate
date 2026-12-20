//! A read names the spelling the process opens. A Git row for the
//! destination, or its absence, says nothing about the links on that path.

mod parents;

use super::{Take, Walk};
use crate::files::ignored::{Digests, Entries};
use crate::files::stamp::refused;
use crate::files::{Files, Kind, Stop};
use fastgate_base::path::slashes;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A file has one containing folder. A directory or pattern also admits
/// new names below it, including when neither inventory has a match.
enum Read {
    File(PathBuf),
    Missing(String),
    Tree,
    Protected,
}

impl Walk<'_> {
    pub(in crate::files::ignored) fn explicit_reads(
        &mut self,
        files: &Files,
        entries: &Entries,
        loose: &[String],
    ) -> Result<Digests, Stop> {
        let mut read_parents = Digests::new();
        let mut roots = BTreeSet::new();
        for read in &self.wanted.reads {
            let own = self.wanted.project.join(crate::globs::literal(&read.glob));
            let kind = if crate::globs::pattern(&read.glob) {
                Read::Tree
            } else {
                let path =
                    slashes(&own).ok_or_else(|| refused(".", "has an invalid declared read"))?;
                self.read_path(&path, files, true)?
            };
            match kind {
                Read::Tree => {
                    roots.insert(own);
                }
                Read::Missing(parent) => self.record_parent(&mut read_parents, &parent)?,
                Read::File(real) => {
                    let parent = real
                        .parent()
                        .and_then(|p| p.strip_prefix(&self.look.root).ok())
                        .and_then(slashes)
                        .ok_or_else(|| refused(".", "has an invalid read folder"))?;
                    self.record_parent(&mut read_parents, &parent)?;
                    // A directory link can itself sit in a swapped subtree.
                    if real != self.look.root.join(&own)
                        && let Some(dir) = own.parent()
                    {
                        let name = slashes(dir)
                            .ok_or_else(|| refused(".", "has an invalid read folder"))?;
                        self.record_parent(&mut read_parents, &name)?;
                    }
                }
                Read::Protected => {}
            }
        }
        // A check tool reports its own reads. Its inventory already holds
        // links by text and destination and its reported reads must be
        // covered before publication. Its selection glob is not that list.
        if !roots.is_empty() && self.wanted.opens.is_none() {
            self.expand_reads(files)?;
            self.listed_reads(files, loose)?;
            self.tree_parents(files, entries, &roots, &mut read_parents)?;
        }
        Ok(read_parents)
    }

    // A glob and a literal folder use the same proof. The normal walk has
    // already enumerated the names, including through folder links.
    fn listed_reads(&mut self, files: &Files, loose: &[String]) -> Result<(), Stop> {
        let found = self
            .folders
            .iter()
            .flat_map(|folder| &folder.files)
            .chain(loose);
        let mut names = Vec::new();
        for path in found {
            self.check_time(path)?;
            if self.globs.declared(path, false) {
                names.push(path.clone());
            }
        }
        for name in names {
            self.read_path(&name, files, false)?;
        }
        Ok(())
    }

    // A pattern can cross a listed directory link. Git never lists its
    // descendants under that name, even in a partly tracked directory.
    fn expand_reads(&mut self, files: &Files) -> Result<(), Stop> {
        self.check_time(".")?;
        for (path, folder) in files.listed_links() {
            self.check_time(path)?;
            if self.globs.declared(path, folder.is_some()) {
                self.read_path(path, files, false)?;
            }
        }
        // A refused row may itself be an unresolved directory link.
        for (path, why) in &*files.table.refused {
            self.check_time(path)?;
            if self.globs.declared(path, false)
                || self.globs.declared(path, true) && super::is_link(&self.look.root.join(path))
            {
                return Err(Stop::Refused(why.clone()));
            }
        }
        Ok(())
    }

    /// Resolve the exact path first. A regular file already in the checkout
    /// index has a content stamp. Other files need one under the read name.
    fn read_path(&mut self, path: &str, files: &Files, literal: bool) -> Result<Read, Stop> {
        self.check_time(path)?;
        let own = Path::new(path);
        if fastgate_base::forbidden(own) {
            return Ok(Read::Protected);
        }
        let full = self.look.root.join(own);
        if self.chains.contains_key(path) {
            return Ok(if self.folder_links.contains(path) {
                Read::Tree
            } else {
                Read::File(full)
            });
        }
        let lost = || {
            refused(
                path,
                "has an unresolved link destination or missing declared input",
            )
        };
        let Some((chain, real)) = self.chain(path, &full, true) else {
            // Only a literal can be optional. A glob match we just
            // listed must still exist, and no broken link proves absence.
            if !literal {
                return Err(lost());
            }
            return missing_parent(&self.look.root, own)
                .map(Read::Missing)
                .ok_or_else(lost);
        };
        let meta = real.symlink_metadata().map_err(|_| lost())?;
        if meta.is_dir() {
            if real != full && super::is_link(&full) {
                self.folder_links.insert(path.to_owned());
                self.resolved.insert(path.to_owned(), Some(real));
                self.chains.insert(path.to_owned(), chain);
                self.folder(path.to_owned(), Take::Named)?;
            }
            return Ok(Read::Tree);
        }
        if !meta.is_file() {
            return Err(lost());
        }
        if real != full || files.file(own).is_none_or(|file| file.kind != Kind::File) {
            self.chains.insert(path.to_owned(), chain);
        }
        Ok(Read::File(real))
    }
}

/// Recheck only after failed resolution, so a successful read never
/// stats each component twice. Every later look resolves the name again.
/// The nearest existing parent changes even when a command creates,
/// reads and removes the missing entry between the two looks.
fn missing_parent(root: &Path, name: &Path) -> Option<String> {
    use fastgate_base::fs::windows_rules::Input;
    if fastgate_base::forbidden(name) || name.starts_with(".git") {
        return None;
    }
    let mut path = root.to_owned();
    for part in name.components() {
        let std::path::Component::Normal(part) = part else {
            return None;
        };
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() && Input::of(&meta) != Input::Redirect => {}
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
                return slashes(path.parent()?.strip_prefix(root).ok()?);
            }
            _ => return None,
        }
    }
    None
}
