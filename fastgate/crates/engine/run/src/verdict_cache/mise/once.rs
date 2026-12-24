//! What mise sets in a place, asked once for all looks of a command that starts nothing. An unchanged
//! gate looks at its tests and at each rung on its own, and none of these looks knows the answers of
//! another.
//!
//! What decides an answer is looked at again each time, but a tool can bring a rule of its own that
//! reads more. So an answer stands for a later one only in a process that started no program so far
//! and waited for no other run: one that still runs could change what no file here tells.

use super::{Listed, Place};
use crate::verdict_cache::Unkeyable;
use crate::verdict_cache::inside::Inside;
use crate::verdict_cache::tools::toolset;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::started::{Mark, asking};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Each answer by the digest of all that decides it.
type Known = BTreeMap<[u8; 32], Arc<Inside>>;
static KNOWN: Mutex<Known> = Mutex::new(BTreeMap::new());

/// What `ask` answers, or what it answered before where the same `decides`. Where something does, mise
/// starts no script of the project for it, so the question counts as no start.
pub(super) fn once(
    decides: Option<[u8; 32]>,
    ask: impl FnOnce() -> Result<Arc<Inside>, Unkeyable>,
) -> Result<Arc<Inside>, Unkeyable> {
    let Some(decides) = decides.filter(|_| Mark::BEGINNING.quiet()) else {
        return ask();
    };
    if let Some(said) = known().get(&decides) {
        return Ok(Arc::clone(said));
    }
    let said = asking(ask)?;
    known().insert(decides, Arc::clone(&said));
    Ok(said)
}

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The digest of all that decides what `mise` sets in `place`: mise itself, the variables, the tools
/// in `versions`, and each file of `listed` as it is now. No such file is opened. `None` when a value
/// may be another one at each start, or when one of these cannot be told.
pub(super) fn decides(
    (mise, removes): (&str, &BTreeSet<String>),
    place: &Place<'_>,
    (listed, versions): (&Listed, &str),
) -> Option<[u8; 32]> {
    if listed.moves() || place.launch.1.contains_key("MISE_ENV_FILE") {
        return None;
    }
    let state = |path| Identity::from_path(path, &std::fs::metadata(path).ok()?).ok();
    let files = listed.files.iter().map(|path| Some((path, state(path)?)));
    let files: Vec<_> = files.collect::<Option<_>>()?;
    let mise = toolset::identity(Path::new(mise))?;
    let all = (mise, place.cwd, place.launch, removes, files, versions);
    Some(Sha256::digest(serde_json::to_vec(&all).ok()?).into())
}
