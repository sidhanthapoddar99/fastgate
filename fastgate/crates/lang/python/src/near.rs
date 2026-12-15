//! Python's part of starting the test files nearest the run's change first in each group: which
//! files to place, the scan of their imports, and the files that another one needs. The thread,
//! its answer file and the steps themselves are `fastgate_workspace::near`'s.

use crate::is_test_file;
use fastgate_workspace::imports::{Sources, python};
use fastgate_workspace::near::{Near, Steps, placed};
use std::collections::BTreeSet;
use std::path::PathBuf;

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

/// Starts the scan beside the run. Its answer goes to `file`, and dropping what this gives closes
/// that file.
pub(crate) fn start(change: Change, file: PathBuf) -> Near {
    let root = change.root.clone();
    Near::start(root, python::reads, file, move |mut sources| {
        // A changed test file is the nearest of all, also a new one that no earlier run has placed.
        let new = change.changed.iter().filter(|file| is_test_file(file));
        sources.tests = change.tests.iter().chain(new).cloned().collect();
        let mut steps = steps(&sources, &change.changed);
        keep_needs(&mut steps, &change.needs);
        steps
    })
}

/// The test files of `sources` that a known way leads from to a changed file, with its steps.
pub(crate) fn steps(sources: &Sources<'_>, changed: &[String]) -> Steps {
    if changed.is_empty() {
        return Steps::new();
    }
    placed(&python::scan(sources), &sources.tests, changed)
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
