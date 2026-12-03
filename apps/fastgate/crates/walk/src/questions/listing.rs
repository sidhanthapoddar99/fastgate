//! Answers a recorded directory enumeration.

use super::Walker;
use crate::Refusal;
use crate::live::Spot;
use crate::walked::{Present, Seen};
use fastgate_tree::{Label, Listing, Name, RawEntry};
use std::os::unix::ffi::OsStrExt;

impl Walker<'_, '_> {
    /// The names of the folder at `spot`, without those the run made in it, taken while its stamp
    /// is the one the walk holds for it.
    pub(super) fn listing(&mut self, spot: &Spot, label: &Label) -> Result<(), Refusal> {
        let listing = self.live.list(spot)?;
        let held = self.collect.stamp(label);
        if held != Some(listing.stamp()) {
            let path = spot.path.clone();
            return Err(Refusal::Moved { path });
        }
        let made: Vec<_> = self.changes.made_in(&spot.path).collect();
        let mut entries = Vec::new();
        for entry in listing.raw() {
            let name = std::ffi::OsStr::from_bytes(entry.name());
            if matches!(entry.name(), b"." | b"..") || made.contains(&name) {
                continue;
            }
            let Some(kind) = entry.kind() else {
                let path = spot.path.join(name);
                return Err(Refusal::NoAnswer {
                    path,
                    why: fastgate_answer::Refused::Incomplete,
                });
            };
            entries.push(RawEntry {
                name: Name::new(entry.name())?,
                kind: crate::walked::tree_kind(kind),
                ino: entry.inode(),
                offset: entry.offset(),
            });
        }
        let present = Present::listed(*listing.stamp(), Listing::native(entries)?);
        self.collect.observe(spot, Seen::Present(present))?;
        Ok(())
    }
}
