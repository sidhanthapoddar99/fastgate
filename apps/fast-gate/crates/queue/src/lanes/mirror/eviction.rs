use super::{Contents, Mirror, pin_error, tree};
use crate::lanes::fs::OwnedRoot;
use crate::lanes::{Generation, LanePins};
use crate::model::RunId;
use rustix::io::{Errno, Result};
use std::ffi::OsString;
use std::path::Path;

pub(super) enum Removal {
    Quarantine(OsString),
    Unlink,
    RemoveRoot,
    Gone,
}

impl Mirror {
    /// Remove the independently owned staging tree while the current generation is retiring.
    /// That tree can still hold a predecessor when a later writer cancelled or used a delta.
    pub fn evict(&mut self, pins: &mut LanePins, generation: &Generation) -> Result<()> {
        self.evict_with(pins, generation, |_| Ok(()))
    }

    fn evict_with(
        &mut self,
        pins: &mut LanePins,
        generation: &Generation,
        before_unlink: impl FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        if generation.lane() != &self.lane {
            return Err(Errno::STALE);
        }
        let claim = pins
            .staging_retirement(generation, self.root.identity)
            .map_err(pin_error)?;
        match &self.contents {
            Contents::Empty => self.queue_removal(generation)?,
            Contents::Preparing(owned) | Contents::Prepared(owned, _)
                if owned == generation || generation.follows(owned) =>
            {
                self.queue_removal(generation)?
            }
            Contents::Evicting(owner, _) if owner == generation => {}
            _ => return Err(Errno::STALE),
        };
        let Contents::Evicting(_, removal) = &mut self.contents else {
            return Err(Errno::STALE);
        };
        removal.progress(&mut self.root, &mut self.inventory, before_unlink)?;
        rustix::fs::fsync(&self.root.parent)?;
        self.update_journal(generation, |journal, owner| journal.removed(owner, "stage"))?;
        *claim = None;
        Ok(())
    }

    fn queue_removal(&mut self, generation: &Generation) -> Result<()> {
        let name = format!(".retired-{}", RunId::generate());
        self.update_journal(generation, |journal, owner| {
            journal.rename_stage(owner, &name)
        })?;
        self.contents = Contents::Evicting(generation.clone(), Removal::Quarantine(name.into()));
        Ok(())
    }
}

impl Removal {
    fn progress(
        &mut self,
        root: &mut OwnedRoot,
        inventory: &mut tree::Inventory,
        mut before_unlink: impl FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        loop {
            *self = match self {
                Self::Quarantine(name) => {
                    root.verify_name()?;
                    tree::verify_owned(&root.fd, inventory)?;
                    root.quarantine(name)?;
                    Self::Unlink
                }
                Self::Unlink => {
                    unlink_owned(root, inventory, &mut before_unlink)?;
                    Self::RemoveRoot
                }
                Self::RemoveRoot => {
                    root.remove_empty()?;
                    Self::Gone
                }
                Self::Gone => return Ok(()),
            }
        }
    }
}

fn unlink_owned(
    root: &OwnedRoot,
    inventory: &mut tree::Inventory,
    before_unlink: &mut impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    root.verify_name()?;
    tree::verify_owned(&root.fd, inventory)?;
    while let Some((path, identity)) = inventory.last_key_value() {
        before_unlink(path)?;
        tree::remove_entry(&root.fd, path, *identity)?;
        inventory.pop_last();
    }
    Ok(())
}

#[cfg(test)]
mod tests;
