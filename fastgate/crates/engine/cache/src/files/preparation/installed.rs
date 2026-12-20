//! An installed package folder at the handoff: its own id and its entries, without the bytecode
//! caches that a program importing the package writes there.

use super::{Directories, remaining, unavailable};
use crate::Unkeyable;
use crate::files::stamp::Stamp;
use crate::key::feed;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

/// Past this many entries a package folder keeps its own stamp at the handoff too, so listing one
/// costs a bounded amount and an unusual folder can only stop a consumer, never pass one.
pub(crate) const MOST_ENTRIES: usize = 4096;

/// The cache folder Python writes beside the modules it imports.
const BYTECODE: &str = "__pycache__";

impl Directories {
    /// The revision of the installed package folder at `path` for the handoff, listed once for
    /// every consumer of the moment, or `None` when its own stamp must count there as well: it is
    /// no real folder, it cannot be listed, or it holds more than [`MOST_ENTRIES`] entries. The
    /// lock is not held while the folder is read, so two consumers may list it at once.
    pub(super) fn package(
        &self,
        path: &Path,
        until: Instant,
    ) -> Result<Option<[u8; 32]>, Unkeyable> {
        let known = self
            .packages
            .lock()
            .map_err(|_| unavailable())?
            .get(path)
            .copied();
        if let Some(known) = known {
            return Ok(known);
        }
        let _timer = fastgate_base::trace::agg_span("cache_installed_folder");
        let listed = package_folder(path, until)?;
        let mut seen = self.packages.lock().map_err(|_| unavailable())?;
        seen.insert(path.into(), listed);
        Ok(listed)
    }
}

/// A package folder's own id and every entry but a real `__pycache__` folder, each by name and by
/// what says it is the same entry: its file id and kind, and for a file its size and last write.
/// The folder's times are left out, because they move with a cache written inside it.
fn package_folder(path: &Path, until: Instant) -> Result<Option<[u8; 32]>, Unkeyable> {
    // A link may lead out of the environment, so only a real folder is listed.
    let Ok(Some((meta, own))) = Stamp::at(path) else {
        return Ok(None);
    };
    if !meta.is_dir() {
        return Ok(None);
    }
    let Ok(listing) = fs::read_dir(path) else {
        return Ok(None);
    };
    let mut entries = BTreeMap::new();
    for entry in listing {
        remaining(until)?;
        let Ok(entry) = entry else { return Ok(None) };
        let Ok(kind) = entry.file_type() else {
            return Ok(None);
        };
        let name = entry.file_name();
        if kind.is_dir() && name == BYTECODE {
            continue;
        }
        if entries.len() == MOST_ENTRIES {
            return Ok(None);
        }
        let Ok(Some((_, stamp))) = Stamp::at(&entry.path()) else {
            return Ok(None);
        };
        entries.insert(name, stamp.installed(kind.is_dir()));
    }
    let mut hash = Sha256::new_with_prefix(b"fastgate-installed-folder-v2\0");
    hash.update(own.installed(true).map(u64::to_le_bytes).concat());
    for (name, numbers) in &entries {
        let numbers = numbers.map(u64::to_le_bytes).concat();
        feed(&mut hash, name.as_encoded_bytes(), &numbers);
    }
    Ok(Some(hash.finalize().into()))
}
