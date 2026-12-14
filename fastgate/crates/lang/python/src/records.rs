//! What the last runs of a target taught about its test files: their times, and which of them need
//! another. A record only places files and spares a second attempt. It never answers for a test.

use crate::Folder;
use fastgate_base::fs::atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Records {
    /// The milliseconds of one pytest process beside its files.
    pub start: f64,
    pub files: BTreeMap<String, FileRecord>,
    /// The files of each process of the last run, in the order they ran. Those of which no case
    /// started come last.
    pub groups: Vec<Vec<String>>,
    /// Why the project's settings need one process, as the last run in one process read them.
    pub alone: Option<String>,
    /// Why groups do not work here, once a run has shown it.
    pub clash: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct FileRecord {
    /// The milliseconds it took, with the fixtures it was the first to ask for.
    pub ms: f64,
    pub passed: bool,
    /// Its last failure was its own: it failed in the project's own order too, or beside the files
    /// it had passed with.
    pub own: bool,
    /// The file it passes only after.
    pub needs: Option<String>,
}

impl Records {
    /// A record that is missing or cannot be read is an empty one.
    pub(crate) fn load(folder: Folder<'_>, target: &str) -> Self {
        let bytes = path(folder, target)
            .and_then(|path| std::fs::read(path).map_err(|why| why.to_string()));
        bytes
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, folder: Folder<'_>, target: &str) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|why| why.to_string())?;
        atomic::write_unflushed(&path(folder, target)?, &bytes).map_err(|fault| fault.cause)
    }

    /// Whether a failure of `file` is its own, so a second attempt could only hide it: its last one
    /// was, or it passed after some of the same files. `before` says which files ran before it.
    pub(crate) fn owns_failure(&self, file: &str, before: &dyn Fn(&str) -> bool) -> bool {
        let passed_after = |group: &Vec<String>| {
            let place = group.iter().position(|name| name == file);
            place.is_some_and(|place| group[..place].iter().all(|name| before(name)))
        };
        let record = self.files.get(file);
        record.is_some_and(|record| {
            record.own || record.passed && self.groups.iter().any(passed_after)
        })
    }
}

fn path(folder: Folder<'_>, target: &str) -> Result<PathBuf, String> {
    let folder = folder().map_err(|fault| fault.cause)?;
    Ok(folder.join(format!("{target}.json")))
}
