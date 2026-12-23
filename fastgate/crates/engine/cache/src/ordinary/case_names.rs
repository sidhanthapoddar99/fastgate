//! The names of the cases that a pass of a whole target proved, for a run that keeps to some of
//! them. The pass holds a digest, and the list stands beside it under that digest. So the passes of
//! many states of the files share one list, and a run of the whole target never reads it.

use super::{MAX_ENTRY, Results, sealed};
use crate::maintenance::automatic::{self, NAMES};
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::fs::regular;
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::SystemTime;
use std::{fs, io};

/// The cases of one pass, by the IDs that a report shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseNames {
    pub passed: Vec<String>,
    /// The ones that the runner found and left out.
    pub skipped: Vec<String>,
}

impl Results {
    /// Keeps `names`, and gives what a pass holds to find them again. `None` when they cannot be
    /// kept, so that the pass answers for the whole target alone.
    pub fn keep_names(&self, mut names: CaseNames) -> Option<String> {
        // A runner ends its cases in another order each time.
        names.passed.sort_unstable();
        names.skipped.sort_unstable();
        let data = serde_json::to_vec(&names).ok()?;
        if data.len() > MAX_ENTRY {
            return None;
        }
        let digest = self.names_digest(&data);
        let bytes = sealed::seal(&data);
        with_ordinary(&self.names(&digest), LockMode::Shared, |path| {
            keep(path, &bytes)
        })
        .and_then(|kept| kept)
        .ok()
        .map(|()| digest)
    }

    /// The names that `digest` finds, unless they are gone, damaged or those of another pass.
    pub fn case_names(&self, digest: &str) -> Option<CaseNames> {
        let bytes = regular::read(&self.names(digest), sealed::HEAD + MAX_ENTRY);
        let bytes = bytes.ok().flatten()?;
        let data = sealed::open(&bytes)?;
        let own = self.names_digest(data) == digest;
        own.then(|| serde_json::from_slice(data).ok()).flatten()
    }

    fn names_digest(&self, data: &[u8]) -> String {
        hex::encode(self.keys.for_result(&Sha256::digest(data).into()))
    }

    fn names(&self, digest: &str) -> std::path::PathBuf {
        self.folder.join(format!("{NAMES}{digest}.json"))
    }
}

/// Writes `bytes` at `path`, or makes the same list that is there as young as the pass that needs
/// it, because the store drops its oldest entries first.
fn keep(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let there = regular::read(path, bytes.len()).ok().flatten();
    if there.is_some_and(|there| there == bytes) {
        let file = fs::File::options().write(true).open(path)?;
        return file.set_modified(SystemTime::now());
    }
    automatic::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ordinary::tests::Fixture;
    use std::time::Duration;

    #[test]
    fn a_list_is_kept_once_stays_young_and_a_damaged_one_is_none() {
        let store = &Fixture::new().store;
        let names = |passed: &[&str]| CaseNames {
            passed: passed.iter().map(|name| (*name).to_owned()).collect(),
            skipped: vec!["later".into()],
        };
        let digest = store.keep_names(names(&["b", "a"])).expect("kept");
        assert_eq!(store.case_names(&digest), Some(names(&["a", "b"])));
        assert_ne!(store.keep_names(names(&["a"])), Some(digest.clone()));

        let path = store.names(&digest);
        let old = SystemTime::now() - Duration::from_secs(3600);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(old).unwrap();
        let same = store.keep_names(names(&["a", "b"]));
        assert_eq!(same.as_ref(), Some(&digest), "in any order");
        assert!(fs::metadata(&path).unwrap().modified().unwrap() > old);

        // A whole list in the place of another one is not the list of that pass.
        let other = store.keep_names(names(&["c"])).expect("kept");
        fs::copy(store.names(&other), &path).unwrap();
        assert_eq!(store.case_names(&digest), None);
        store.keep_names(names(&["a", "b"])).expect("kept again");

        let len = fs::metadata(&path).unwrap().len() as usize;
        fs::write(&path, vec![0; len]).unwrap();
        assert_eq!(store.case_names(&digest), None);
        store.keep_names(names(&["a", "b"])).expect("kept again");
        assert_eq!(store.case_names(&digest), Some(names(&["a", "b"])));
    }
}
