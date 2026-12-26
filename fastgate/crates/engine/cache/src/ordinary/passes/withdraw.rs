//! The way out where a failure cannot be written down, such as on a full disk. Two steps only delete
//! files, which every full disk allows. The older passes of the target go. Then the era of the store
//! ends, so a run under way keeps no pass of any target, although it finds the failure nowhere.
//!
//! A version of fastgate that knows no era asks for the target's disable marker. So a file goes in the
//! place of that too, which the deletions often made the room for. It is empty when its text does not
//! fit.
//!
//! A marker from two wrong passes stands there for its own reason and stays as it is. One of this kind
//! goes at the first look that can write the mark of an end of all passes.

use super::super::Results;
use super::Outlives;
use super::marks::unique;
use super::record::{Owned, owned, purge};
use super::take_back::remembered;
use crate::maintenance::{
    LockMode, NOT_WRITTEN, disabled_reason, record_disable_locked, step, with_ordinary,
};
use fastgate_base::fs::era;
use std::path::Path;
use std::{fs, io};

/// The file of the era, beside the passes.
pub(super) const ERA: &str = "era";

impl Results {
    /// The era of the store now.
    pub fn era(&self) -> Option<String> {
        era::now(&self.folder.join(ERA))
    }

    /// The era that lasted when the store was opened, which is before the run looked at anything.
    pub fn era_at_first(&self) -> Option<&str> {
        self.opened.as_deref()
    }

    /// Begins the next era of the store after one was ended, or the first one, and gives the one that
    /// lasts.
    pub(in crate::ordinary) fn begin_era(&self) -> Option<String> {
        let now = self.era();
        if now.is_some() || !self.writable {
            return now;
        }
        let era = self.folder.join(ERA);
        // Without one no pass is stored.
        let _ = with_ordinary(&era, LockMode::Exclusive, |era| {
            #[cfg(test)]
            crate::maintenance::full::refuse()?;
            era::begin(era)
        });
        self.era()
    }

    /// Ends every pass of `target` after a failure of the run `run` over files that nobody knows any
    /// more, also a pass that a run under way in any checkout stores later.
    pub fn end_all(&self, target: &str, run: &str) -> Result<(), Outlives> {
        // The mark comes first: a pass that such a run stores later has a key that no look makes.
        let Ok(marked) = self.mark(&self.ended(target), &unique(run)) else {
            let withdrawn = self.withdraw(target);
            return withdrawn.then_some(()).ok_or(Outlives::NothingWorked);
        };
        match marked.beside {
            // No look finds the passes any more, so one that cannot be deleted does no harm.
            true => drop(self.delete_passes(target, |_| Ok(()))),
            false => drop(self.withdraw(target)),
        }
        marked.on_disk()
    }

    /// Takes the way out for `target`, and says whether it ended every pass from before.
    pub(super) fn withdraw(&self, target: &str) -> bool {
        let known = owned(&self.folder, target, &Owned::new()).unwrap_or_default();
        with_ordinary(&self.disabled(target), LockMode::Exclusive, |marker| {
            // Ending the era first only unlinks one file, makes room on a full disk, and ends
            // every green in the run graph before a kill after `purge` can leave it behind.
            let ended = era::end(&marker.with_file_name(ERA)).is_ok();
            let folder = marker.parent();
            let deleted = folder.is_some_and(|folder| purge(folder, target, &known).is_ok());
            step("marker", || switch_off(marker, target)).is_ok() || (deleted && ended)
        })
        .unwrap_or(false)
    }

    /// Deletes every stored pass of `target`, and then goes on with `then`, which gets the path of the
    /// target's marker, with the same lock.
    pub(super) fn delete_passes<T>(
        &self,
        target: &str,
        then: impl FnOnce(&Path) -> io::Result<T>,
    ) -> io::Result<T> {
        let known = owned(&self.folder, target, &Owned::new())?;
        with_ordinary(&self.disabled(target), LockMode::Exclusive, |marker| {
            let folder = marker.parent().ok_or(io::ErrorKind::InvalidInput)?;
            purge(folder, target, &known)?;
            then(marker)
        })?
    }

    /// Lets `target` reuse passes again when only the way out keeps it from that and the store can be
    /// written once more. No pass from before may come back with it, so their end is written first.
    pub(super) fn restore(&self, target: &str, run: &str) {
        if !self.writable || !of_ours(&self.disabled(target)) {
            return;
        }
        let ended = self.mark(&self.ended(target), &unique(run));
        if ended.is_ok_and(|ended| ended.beside && ended.on_disk().is_ok()) {
            let _ = self.delete_passes(target, |marker| match of_ours(marker) {
                true => step("lift marker", || fs::remove_file(marker)),
                false => Ok(()),
            });
        }
    }
}

/// Puts a marker of ours at `marker`, unless one that counts is there.
fn switch_off(marker: &Path, target: &str) -> io::Result<()> {
    #[cfg(test)]
    crate::maintenance::full::refuse()?;
    if marker.exists() && !remembered(marker) {
        fs::remove_file(marker)?;
    }
    if record_disable_locked(marker, Some(target), NOT_WRITTEN).is_ok() {
        return Ok(());
    }
    match fs::File::create_new(marker) {
        // Its text landed and only the flush failed.
        Err(why) if why.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        made => made.map(drop),
    }
}

/// Whether the file at `marker` is there and is one that the way out put there.
pub(super) fn of_ours(marker: &Path) -> bool {
    disabled_reason(marker).is_some_and(|reason| reason == NOT_WRITTEN)
}
