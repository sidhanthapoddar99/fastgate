//! One folder listing can supply both Cargo programs and ordinary inputs.
//! Charge their union to the entry budget and check time even on discarded rows.

use super::kind::{Child, runs};
use super::{Stop, Walk, too_much};
use crate::files::stamp::{refused, unreadable};
use std::fs;
use std::time::Instant;

/// The retained entries of all the ignored folders share one budget.
/// The deadline applies to every inspection, even when nothing is kept.
const MOST_ENTRIES: usize = 50_000;

/// The directory kind may depend on its last entry. Keep the temporary
/// listing and pending work queues within the allocation that already
/// fits a full input budget, even when every entry will be discarded.
const MOST_BUFFERED: usize = MOST_ENTRIES.next_power_of_two();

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
        mut children: Option<&mut Vec<Child>>,
    ) -> Result<(), Stop> {
        self.check_time(path)?;
        let failed = |why| unreadable(path, &why);
        // An ordinary read and a Cargo scan used to list separately.
        // A platform was also listed to discover profiles. Preserve that
        // eligibility boundary without repeating any directory reads.
        let visits = 1
            + usize::from(programs == Some(CargoFolder::Platform))
            + usize::from(programs.is_some() && children.is_some());
        for entry in fs::read_dir(self.look.root.join(path)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            self.check_time(path)?;
            if cfg!(any(windows, test)) {
                self.inspected = self.inspected.saturating_add(visits);
            }
            let name = entry.file_name().into_string();
            let name = name.map_err(|_| refused(path, "holds a name that is not UTF-8"))?;
            let kind = entry.file_type().map_err(failed)?;
            if !kind.is_dir() && !kind.is_file() && !kind.is_symlink() {
                continue;
            }
            if !self.look.exclude.is_empty() {
                let at = format!("{path}/{name}");
                if self.look.exclude.skips(at.as_ref(), kind.is_dir())
                    && !self.globs.lifts(&at, &self.look.exclude)
                {
                    continue;
                }
            }
            let meta = entry.metadata().ok();
            let to_folder = || fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
            let folder_link = kind.is_symlink() && to_folder();
            let away = folder_link && self.leads_away(&format!("{path}/{name}"), &name);
            let folder = kind.is_dir() || away;
            let size = meta.as_ref().map_or(0, fs::Metadata::len);
            let program =
                programs.is_some() && !folder && meta.is_some_and(|meta| runs(&name, &meta));
            if program {
                self.count(path)?;
                self.add(format!("{path}/{name}"), size);
            } else if folder && programs == Some(CargoFolder::Platform) {
                self.check_buffer(path, self.programs.len() + 1)?;
                self.programs
                    .insert(format!("{path}/{name}"), CargoFolder::Profile);
            }
            if let Some(children) = &mut children {
                self.check_buffer(path, children.len() + 1)?;
                children.push(Child {
                    folder,
                    link: kind.is_symlink(),
                    folder_link,
                    size,
                    program,
                    name,
                });
            }
        }
        self.check_time(path)?;
        self.cover.listed(path);
        Ok(())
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
