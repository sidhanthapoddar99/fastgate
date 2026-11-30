use super::{Contents, Mirror, MirrorManifest, tree};
use crate::lanes::{Generation, LanePins};
use crate::model::RunId;
use rustix::io::{Errno, Result};
use std::ffi::OsStr;

impl Mirror {
    /// Remove precisely the owned staging tree named by a retiring generation. The broker
    /// must have flushed retirement intent and retain the charge through verified removal.
    /// An unverified root or entry is left for fenced recovery.
    pub fn evict(&mut self, pins: &LanePins, generation: &Generation) -> Result<()> {
        if generation.lane() != &self.lane || !pins.is_retiring(generation) {
            return Err(Errno::STALE);
        }
        let (manifest, inventory) = match &self.contents {
            Contents::Empty => (MirrorManifest::empty(), tree::Inventory::new()),
            Contents::Prepared(prepared, manifest, inventory) if prepared == generation => {
                (manifest.clone(), inventory.clone())
            }
            _ => return Err(Errno::STALE),
        };
        self.root.verify_name()?;
        tree::verify(&self.root.fd, &manifest, &inventory)?;

        self.contents = Contents::Invalid;
        let quarantine = format!(".retired-{}", RunId::generate());
        self.root.quarantine(OsStr::new(&quarantine))?;
        tree::verify(&self.root.fd, &manifest, &inventory)?;
        for (path, description) in manifest.entries.iter().rev() {
            let identity = *inventory.get(path).ok_or(Errno::STALE)?;
            tree::remove_entry(&self.root.fd, path, description, identity)?;
        }
        self.root.remove_empty()
    }
}

#[cfg(test)]
mod tests;
