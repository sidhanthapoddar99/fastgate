//! The files of the checkout for a service that wants to know whether it is still what it was. One
//! process looks once: what is in a file is read anew at each question, so only a file that is new
//! since the process began is not known to it yet.

use fastgate_cache::files::Files;
use fastgate_workspace::config::Loaded;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// What this process found in the checkout of `loaded`.
pub(super) fn files(loaded: &Loaded) -> Result<Arc<Files>, String> {
    static KNOWN: Mutex<BTreeMap<PathBuf, Arc<Files>>> = Mutex::new(BTreeMap::new());
    // Whoever comes second waits for the first look and does not make one of its own.
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(files) = known.get(&loaded.root) {
        return Ok(Arc::clone(files));
    }
    let files = Arc::new(super::behind::checkout(loaded)?);
    known.insert(loaded.root.clone(), Arc::clone(&files));
    Ok(files)
}
