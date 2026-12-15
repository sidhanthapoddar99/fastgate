//! How many steps each test file stands from the run's change, read from the imports of the
//! checkout's Python files, so each group starts the nearest files first and a failure shows
//! sooner. It only orders: a file the scan cannot place keeps its place, and every file still runs.
//!
//! The scan runs on a thread of its own while the processes start, so a run never waits for it. A
//! process reads its answer once it has collected its files. One that collects before the answer
//! is there keeps its order.

use crate::is_test_file;
use fastgate_base::fs::atomic;
use fastgate_workspace::git::Repo;
use fastgate_workspace::imports::{Sources, python};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Steps from a test file to the nearest changed file, with 0 for a changed test file.
pub(crate) type Steps = BTreeMap<String, usize>;

/// The change, and the test files to place against it.
pub(crate) struct Change {
    pub root: PathBuf,
    /// The files the run's change holds, relative to the root.
    pub changed: Vec<String>,
    /// The test files to place.
    pub tests: BTreeSet<String>,
    /// Each file that passes only after another, with that other one.
    pub needs: Vec<(String, String)>,
}

/// A scan that runs beside the processes. Dropping it closes its file, so a scan that ends after
/// the run writes nothing into a folder that is being removed.
pub(crate) struct Near {
    open: Arc<Mutex<bool>>,
}

impl Near {
    /// Starts the scan, which writes its answer to `file` as JSON when it places any test file.
    pub(crate) fn start(change: Change, file: PathBuf) -> Self {
        let open = Arc::new(Mutex::new(true));
        let still = Arc::clone(&open);
        let scan = move || {
            let steps = steps(&change);
            let open = still.lock().unwrap_or_else(PoisonError::into_inner);
            if *open && !steps.is_empty() {
                let text = serde_json::to_vec(&steps).unwrap_or_default();
                // A process that finds no answer keeps its order, which is all a failure costs.
                let _ = atomic::write_unflushed(&file, &text);
            }
        };
        let thread = std::thread::Builder::new().name("fastgate-near".to_owned());
        // A thread that cannot start leaves every process in its own order.
        let _ = thread.spawn(scan);
        Self { open }
    }
}

impl Drop for Near {
    fn drop(&mut self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

/// The answer for the checkout as it is on disk, or none when Git cannot list its files.
fn steps(change: &Change) -> Steps {
    let Some(files) = checkout(&change.root) else {
        return Steps::new();
    };
    let mut tests = change.tests.clone();
    // A changed test file is the nearest of all, also a new one that no earlier run has placed.
    let new = change.changed.iter().filter(|file| is_test_file(file));
    tests.extend(new.cloned());
    let sources = Sources {
        files: files
            .iter()
            .map(|(name, bytes)| (name.clone(), bytes.as_deref()))
            .collect(),
        tests,
        ..Sources::default()
    };
    let mut steps = placed(&sources, &change.changed);
    keep_needs(&mut steps, &change.needs);
    steps
}

/// Every file Git lists under the root, with the bytes of those the scan reads.
fn checkout(root: &Path) -> Option<BTreeMap<String, Option<Vec<u8>>>> {
    let files = Repo::open(root).and_then(|repo| repo.files()).ok()?;
    let read = |name: &String| {
        let wanted = python::reads(name);
        wanted
            .then(|| std::fs::read(root.join(name)).ok())
            .flatten()
    };
    let files = files.into_iter().map(|name| (read(&name), name));
    Some(files.map(|(bytes, name)| (name, bytes)).collect())
}

/// The test files of `sources` that a known way leads from to a changed file, with its steps.
pub(crate) fn placed(sources: &Sources<'_>, changed: &[String]) -> Steps {
    if changed.is_empty() {
        return Steps::new();
    }
    let reach = python::scan(sources);
    let changed = || changed.iter().map(String::as_str);
    let near = |test: &String| Some((test.clone(), reach.nearest(test, changed())?));
    sources.tests.iter().filter_map(near).collect()
}

/// A file that another passes only after is placed no later than that one. The project's own order
/// put it first, and the sort keeps files of equal steps in that order, so the pair stays in it.
pub(crate) fn keep_needs(steps: &mut Steps, needs: &[(String, String)]) {
    let mut moved = true;
    while moved {
        moved = false;
        for (file, need) in needs {
            let Some(&at) = steps.get(file) else {
                continue;
            };
            if steps.get(need).is_none_or(|known| *known > at) {
                steps.insert(need.clone(), at);
                moved = true;
            }
        }
    }
}

#[cfg(test)]
mod tests;
