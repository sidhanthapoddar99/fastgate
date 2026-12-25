//! Copies that end with their service, because they live nowhere else.
use super::{Claimed, Entry, Journal, Phase, erase, lock, path, sealed};
use std::path::Path;

/// Whether the cleanup of its service ends the copy `entry` too. An older resource can have a copy
/// that is a program of its own, and that one needs its own stop.
pub fn ends_with_its_service(home: &Path, entry: &Entry) -> bool {
    let plan = || {
        entry.pin.as_ref()?;
        let stop = entry.stop.as_ref()?;
        let Phase::Ready { digest } = &stop.phase else {
            return None;
        };
        let parent = Claimed::reopen_claim(&path(home, entry), stop.folder).ok()?;
        sealed(&parent, digest).ok()
    };
    plan().is_some_and(|plan| plan.is_for_copies())
}

/// Gives back a copy whose service has ended since: the service took along what its own cleanup
/// could not end.
pub fn forget_copy(home: &Path, entry: &Entry, journal: &dyn Journal) -> Result<(), String> {
    let stop = entry.stop.as_ref().ok_or("missing stop receipt")?;
    let path = path(home, entry);
    let there = path.try_exists();
    if there.map_err(|_| "cannot inspect cleanup folder")? {
        let parent = Claimed::reopen_claim(&path, stop.folder)?;
        let _guard = lock(&parent)?;
        erase::claimed(parent.path(), stop.folder)
            .map_err(|_| "cannot clear private resource files without crossing a mount")?;
    }
    journal.change(Some(&entry.encode()?), None)
}
