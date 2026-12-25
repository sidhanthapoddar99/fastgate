//! One folder listing can supply both Cargo programs and ordinary inputs.
//! Charge their union to the entry budget and check time even on discarded rows.

use super::kind::Child;
use super::{Phase, Stop, Walk, too_much};
use crate::files::ignored::observed::{EntryKind, Folder, Meta, read_dir};
use crate::files::stamp::{refused, unreadable};
use fastgate_base::fs::file::shut;
use std::time::Instant;
use std::{fs, io};

/// The retained entries of all the ignored folders share one budget.
/// The deadline applies to every inspection, even when nothing is kept.
const MOST_ENTRIES: usize = 50_000;

/// The directory kind may depend on its last entry. Keep the temporary
/// listing and pending work queues within the allocation that already
/// fits a full input budget, even when every entry will be discarded.
pub(in crate::files::ignored) const MOST_BUFFERED: usize = MOST_ENTRIES.next_power_of_two();

/// Both can hold programs. Only a platform can contain another profile.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum CargoFolder {
    Profile,
    Platform,
}

impl Walk<'_> {
    pub(super) fn check_buffer(&self, folder: &str, needed: usize) -> Result<(), Stop> {
        if needed > MOST_BUFFERED {
            return Err(too_much(
                &self.look.exclude,
                folder,
                "exceeded the 65,536-entry directory buffer",
            ));
        }
        Ok(())
    }

    /// The programs that Cargo left for people to start: `target/debug/app`, and the same for each
    /// platform. The rest of its folder only speeds up the next build.
    pub(super) fn programs(&mut self, path: &str, children: &[Child]) -> Result<(), Stop> {
        for child in children {
            self.check_time(path)?;
            if child.folder && !child.name.starts_with('.') {
                let kind = if child.name.matches('-').count() >= 2 {
                    CargoFolder::Platform
                } else {
                    CargoFolder::Profile
                };
                self.check_buffer(path, self.programs.len() + 1)?;
                self.programs.insert(format!("{path}/{}", child.name), kind);
            }
        }
        Ok(())
    }

    /// The entries of a folder. A link to a folder outside the checkout is a folder here, because
    /// nothing else looks at what it leads to.
    pub(super) fn list(
        &mut self,
        path: &str,
        programs: Option<CargoFolder>,
        children: Option<&mut Vec<Child>>,
    ) -> Result<(), Stop> {
        self.timed(Phase::List, |walk| walk.list_now(path, programs, children))
    }

    fn list_now(
        &mut self,
        path: &str,
        programs: Option<CargoFolder>,
        mut children: Option<&mut Vec<Child>>,
    ) -> Result<(), Stop> {
        self.check_time(path)?;
        let full = self.look.root.join(path);
        // An ordinary read and a Cargo scan used to list separately.
        // A platform was also listed to discover profiles. Preserve that
        // eligibility boundary without repeating any directory reads.
        let visits = 1
            + usize::from(programs == Some(CargoFolder::Platform))
            + usize::from(programs.is_some() && children.is_some());
        let seen = self.look.observed.as_ref();
        match seen.and_then(|seen| seen.folder(&full, self.look.until)) {
            Some(Folder::Listed(entries)) => {
                for entry in entries.iter() {
                    self.inspect(path, visits)?;
                    let found = (entry.name.clone(), entry.kind);
                    let child =
                        self.entry(path, found, || entry.meta(&full), programs.is_some())?;
                    self.listed(path, child, programs, children.as_deref_mut())?;
                }
            }
            Some(Folder::Absent) => {
                return Err(unreadable(path, &io::Error::from(io::ErrorKind::NotFound)));
            }
            Some(Folder::TooLarge) | None => {
                self.on_disk(path, (programs, visits), children)?;
            }
        }
        self.check_time(path)?;
        self.cover.listed(path);
        Ok(())
    }

    /// Lists the folder at `path` from disk, as [`Walk::list`] does from the observation.
    fn on_disk(
        &mut self,
        path: &str,
        (programs, visits): (Option<CargoFolder>, usize),
        mut children: Option<&mut Vec<Child>>,
    ) -> Result<(), Stop> {
        self.check_time(path)?;
        let failed = |why| unreadable(path, &why);
        let full = self.look.root.join(path);
        let listed = match read_dir(&full) {
            // It counts by being shut, and its files join the key once they can be read. Where the
            // config means this very folder, something else than a test may read it.
            Err(why) if shut(&full, &why) && !self.globs.spells(path) => {
                self.shut.insert(path.to_owned());
                return Ok(());
            }
            listed => listed.map_err(failed)?,
        };
        for entry in listed {
            let entry = entry.map_err(failed)?;
            self.inspect(path, visits)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| refused(path, "holds a name that is not UTF-8"))?;
            let kind = EntryKind::of(entry.file_type().map_err(failed)?);
            let meta = || entry.metadata().ok().map(|meta| Meta::of(&name, &meta));
            let child = self.entry(path, (name.clone(), kind), meta, programs.is_some())?;
            self.listed(path, child, programs, children.as_deref_mut())?;
        }
        #[cfg(test)]
        crate::files::tests::listed_folder(&self.look.root.join(path));
        Ok(())
    }

    /// Spends the time and the Windows listing count of one entry before the walk looks at it.
    fn inspect(&mut self, path: &str, visits: usize) -> Result<(), Stop> {
        self.check_time(path)?;
        if cfg!(any(windows, test)) {
            self.inspected = self.inspected.saturating_add(visits);
        }
        Ok(())
    }

    /// Takes one entry that [`Walk::list`] found.
    fn listed(
        &mut self,
        path: &str,
        child: Option<Child>,
        programs: Option<CargoFolder>,
        children: Option<&mut Vec<Child>>,
    ) -> Result<(), Stop> {
        let Some(child) = child else {
            return Ok(());
        };
        if child.program {
            self.count(path)?;
            self.add(format!("{path}/{}", child.name), child.size);
        } else if child.folder && programs == Some(CargoFolder::Platform) {
            self.check_buffer(path, self.programs.len() + 1)?;
            self.programs
                .insert(format!("{path}/{}", child.name), CargoFolder::Profile);
        }
        if let Some(children) = children {
            self.check_buffer(path, children.len() + 1)?;
            children.push(child);
        }
        Ok(())
    }

    fn entry(
        &mut self,
        path: &str,
        (name, kind): (String, EntryKind),
        meta: impl FnOnce() -> Option<Meta>,
        programs: bool,
    ) -> Result<Option<Child>, Stop> {
        let link = kind == EntryKind::Link;
        if kind == EntryKind::Other {
            return Ok(None);
        }
        let mut child = Child {
            name,
            folder: kind == EntryKind::Folder,
            link,
            folder_link: false,
            size: 0,
            program: false,
        };
        if (link || !self.look.exclude.is_empty()) && !self.keep_entry(path, &mut child)? {
            return Ok(None);
        }
        match meta() {
            Some(meta) => {
                child.size = meta.size;
                child.program = programs && !child.folder && meta.runs;
            }
            // Only its metadata says whether a file of Cargo's is a program that counts.
            None if programs && !child.folder => {
                let at = format!("{path}/{}", child.name);
                return Err(refused(
                    &at,
                    "could not be looked at to tell whether it is a program",
                ));
            }
            None => {}
        }
        Ok(Some(child))
    }

    /// A directory entry identifies a link before we know its destination.
    /// Keep possible read prefixes long enough to resolve that question.
    fn keep_entry(&mut self, path: &str, child: &mut Child) -> Result<bool, Stop> {
        self.timed(Phase::KeepEntry, |walk| walk.keep_now(path, child))
    }

    fn keep_now(&mut self, path: &str, child: &mut Child) -> Result<bool, Stop> {
        let at = format!("{path}/{}", child.name);
        let rules = &self.look.exclude;
        if rules.skips(at.as_ref(), child.folder)
            && !self
                .globs(&at)
                .lifts(&at, child.folder || child.link, rules)
        {
            return Ok(false);
        }
        let declared = child.link && self.globs(&at).declared(&at, true);
        if child.link {
            child.folder_link = match fs::metadata(self.look.root.join(&at)) {
                Ok(target) => target.is_dir(),
                Err(_) if declared => {
                    return Err(refused(&at, "has an unresolved link destination"));
                }
                Err(_) => false,
            };
            child.folder = child.folder_link && (declared || self.leads_away(&at, &child.name));
        }
        Ok(true)
    }

    pub(super) fn check_time(&self, path: &str) -> Result<(), Stop> {
        if Instant::now() >= self.look.until {
            return Err(too_much(
                &self.look.exclude,
                path,
                "could not be looked through in time",
            ));
        }
        Ok(())
    }

    pub(in crate::files::ignored) fn over_listing_limit(&self) -> bool {
        self.inspected > MOST_ENTRIES
    }

    /// Counts one entry against the bound of the whole walk.
    pub(super) fn count(&mut self, folder: &str) -> Result<(), Stop> {
        self.entries += 1;
        if self.entries > MOST_ENTRIES {
            return Err(too_much(
                &self.look.exclude,
                folder,
                "took the shared ignored input count over 50,000 entries",
            ));
        }
        Ok(())
    }
}
