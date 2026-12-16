//! How far each test file stands from a run's change, worked out beside the run so a test tool can
//! start the nearest files first and a failure shows sooner. It only orders: a file it cannot place
//! keeps its place, and every file still runs.
//!
//! The work runs on a thread of its own while the tool starts, so a run never waits for it. The
//! answer is a JSON object of file paths, relative to the root, and their steps. A tool that looks
//! before the answer is there keeps its own order.

use crate::git::Repo;
use crate::imports::{Reach, Sources};
use fastgate_base::fs::atomic;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Steps from a test file to the nearest changed file, with 0 for a changed test file.
pub type Steps = BTreeMap<String, usize>;

/// Work that runs beside a run. Dropping it closes its answer file, so work that ends after the run
/// writes nothing into a folder that is being removed.
pub struct Near {
    open: Arc<Mutex<bool>>,
}

impl Near {
    /// Lists the checkout under `root`, reads the files `reads` names, and hands them to `answer` on
    /// a thread of its own. What `answer` gives is written to `file`, when it names any file.
    pub fn start<F>(root: PathBuf, reads: fn(&str) -> bool, file: PathBuf, answer: F) -> Self
    where
        F: FnOnce(Sources<'_>) -> Steps + Send + 'static,
    {
        let open = Arc::new(Mutex::new(true));
        let still = Arc::clone(&open);
        let work = move || {
            let Some(files) = checkout(&root, reads) else {
                return;
            };
            let sources = Sources {
                files: files
                    .iter()
                    .map(|(name, bytes)| (name.clone(), bytes.as_deref()))
                    .collect(),
                ..Sources::default()
            };
            write(&still, &file, &answer(sources));
        };
        let thread = std::thread::Builder::new().name("fastgate-near".to_owned());
        // A thread that cannot start leaves the tool in its own order.
        let _ = thread.spawn(work);
        Self { open }
    }
}

impl Drop for Near {
    fn drop(&mut self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

/// Writes `steps` to `file` while the run still reads it and when they name any file.
fn write(open: &Mutex<bool>, file: &Path, steps: &Steps) {
    let open = open.lock().unwrap_or_else(PoisonError::into_inner);
    if *open && !steps.is_empty() {
        let text = serde_json::to_vec(steps).unwrap_or_default();
        // A tool that finds no answer keeps its order, which is all a failure costs.
        let _ = atomic::write_unflushed(file, &text);
    }
}

/// Every file Git lists under the root as the process first found the checkout, with the bytes of
/// those `reads` names, or nothing when Git cannot list them. The order this gives needs no later
/// file: a test that came since runs in its own place.
fn checkout(root: &Path, reads: fn(&str) -> bool) -> Option<BTreeMap<String, Option<Vec<u8>>>> {
    let files = Repo::open_kept(root)
        .and_then(|repo| repo.first_files())
        .ok()?;
    let read = |name: &String| {
        let wanted = reads(name);
        wanted
            .then(|| std::fs::read(root.join(name)).ok())
            .flatten()
    };
    let files = files.into_iter().map(|name| (read(&name), name));
    Some(files.map(|(bytes, name)| (name, bytes)).collect())
}

/// The `tests` that a known way leads from to a changed file, each with its fewest steps.
pub fn placed(reach: &Reach, tests: &BTreeSet<String>, changed: &[String]) -> Steps {
    let changed: Vec<&str> = changed.iter().map(String::as_str).collect();
    let mut steps = reach.steps(&changed);
    steps.retain(|test, _| tests.contains(test));
    steps
}

#[cfg(test)]
mod tests;
