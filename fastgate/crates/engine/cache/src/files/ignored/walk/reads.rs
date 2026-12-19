//! A read names the spelling the process opens. A Git row for the
//! destination, or its absence, says nothing about the links on that path.

mod parents;

use super::{Take, Walk};
use crate::files::ignored::{Digests, Entries};
use crate::files::stamp::refused;
use crate::files::{Files, Kind, Stop};
use fastgate_base::path::slashes;
use std::path::Path;

impl Walk<'_> {
    pub(in crate::files::ignored) fn explicit_reads(
        &mut self,
        files: &Files,
        entries: &Entries,
        loose: &[String],
    ) -> Result<Digests, Stop> {
        let mut read_parents = Digests::new();
        let mut expand = false;
        let mut roots = std::collections::BTreeSet::new();
        for read in &self.wanted.reads {
            if crate::globs::pattern(&read.glob) {
                roots.insert(self.wanted.project.join(crate::globs::start(&read.glob)));
                expand = true;
                continue;
            }
            let own = self.wanted.project.join(&read.glob);
            let path = slashes(&own).ok_or_else(|| refused(".", "has an invalid declared read"))?;
            expand |= self.read_path(&path, files, Some(&mut read_parents))?;
        }
        // A check tool reports its own reads. Its inventory already holds
        // links by text and destination and its reported reads must be
        // covered before publication. Its selection glob is not that list.
        if expand && self.wanted.opens.is_none() {
            self.expand_reads(files)?;
            // A glob and a literal use the same proof. The normal walk has
            // already enumerated the names, including through folder links.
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
                self.read_path(&name, files, None)?;
            }
            if !roots.is_empty() {
                self.glob_parents(files, entries, &roots, &mut read_parents)?;
            }
        }
        Ok(read_parents)
    }

    // A pattern can cross a listed directory link. Git never lists its
    // descendants under that name, even in a partly tracked directory.
    fn expand_reads(&mut self, files: &Files) -> Result<(), Stop> {
        self.check_time(".")?;
        for (path, folder) in files.listed_links() {
            self.check_time(path)?;
            if self.globs.declared(path, folder.is_some()) {
                self.read_path(path, files, None)?;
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
    fn read_path(
        &mut self,
        path: &str,
        files: &Files,
        read_parents: Option<&mut Digests>,
    ) -> Result<bool, Stop> {
        self.check_time(path)?;
        let own = Path::new(path);
        if fastgate_base::forbidden(own) || self.chains.contains_key(path) {
            return Ok(self.folder_links.contains(path));
        }
        let full = self.look.root.join(own);
        let lost = || {
            refused(
                path,
                "has an unresolved link destination or missing declared input",
            )
        };
        let Some((chain, real)) = self.chain(path, &full, true) else {
            // Only a literal can be optional. A glob match we just
            // listed must still exist, and no broken link proves absence.
            let read_parents = read_parents.ok_or_else(lost)?;
            let parent = missing_parent(&self.look.root, own).ok_or_else(lost)?;
            self.record_parent(read_parents, &parent)?;
            return Ok(false);
        };
        let meta = real.symlink_metadata().map_err(|_| lost())?;
        if meta.is_dir() {
            if real != full && super::is_link(&full) {
                self.folder_links.insert(path.to_owned());
                self.resolved.insert(path.to_owned(), Some(real));
                self.chains.insert(path.to_owned(), chain);
                self.folder(path.to_owned(), Take::Named)?;
            }
            return Ok(true);
        }
        if !meta.is_file() {
            return Err(lost());
        }
        if real != full || files.file(own).is_none_or(|file| file.kind != Kind::File) {
            self.chains.insert(path.to_owned(), chain);
        }
        Ok(false)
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
