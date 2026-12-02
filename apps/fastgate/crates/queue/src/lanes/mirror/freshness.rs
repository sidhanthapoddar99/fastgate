use super::manifest::Entry;
use super::{Mirror, MirrorManifest};
use crate::lanes::fs::{entry, mtime, parent};
use crate::lanes::{Generation, LanePins};
use rustix::fs;
use rustix::io::{Errno, Result};
use std::path::Path;
use std::time::SystemTime;

impl Mirror {
    /// Recheck the staged view on a supervised Cargo route that does not need a sealed source.
    pub fn verify_for_cargo(
        &self,
        pins: &LanePins,
        generation: &Generation,
    ) -> Result<&MirrorManifest> {
        let manifest = self.verify(generation)?;
        self.verify_freshness(pins, generation, manifest, |path| {
            let (parent, name) = parent(&self.root.fd, path)?;
            mtime(&fs::fstat(entry(&parent, name)?)?)
        })?;
        Ok(manifest)
    }

    pub(super) fn verify_freshness(
        &self,
        pins: &LanePins,
        generation: &Generation,
        manifest: &MirrorManifest,
        changed_stamp: impl Fn(&Path) -> Result<SystemTime>,
    ) -> Result<()> {
        let Some(anchor) = pins.cargo_reuse(generation).map_err(|_| Errno::STALE)? else {
            return Ok(());
        };
        if manifest.digest() != anchor.manifest {
            return Err(Errno::STALE);
        }
        let (previous, old) = self.previous.as_ref().ok_or(Errno::STALE)?;
        if previous != &anchor.generation || old.digest() != anchor.manifest {
            return Err(Errno::STALE);
        }
        if old.entries.len() != manifest.entries.len() {
            return Err(Errno::OPNOTSUPP);
        }
        let now = SystemTime::now();
        for ((old_path, old), (path, next)) in old.entries.iter().zip(&manifest.entries) {
            if old_path != path {
                return Err(Errno::OPNOTSUPP);
            }
            if old == next {
                continue;
            }
            if !matches!((old, next), (Entry::File { .. }, Entry::File { .. })) {
                return Err(Errno::OPNOTSUPP);
            }
            let stamp = changed_stamp(path)?;
            if stamp <= anchor.newest || stamp > now {
                return Err(Errno::STALE);
            }
        }
        Ok(())
    }
}
