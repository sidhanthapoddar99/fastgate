//! The files a target's build read that its committed inputs leave out, by target, for the whole
//! project. A pass checks each of them by content, but a selection by changed paths goes through
//! the boundaries, which lead from such a file to no target or to another one. The list holds names
//! alone, so it is true in every checkout. One that is out of date only has a target looked up,
//! and a missing one leaves the selection to the committed contract.

use crate::ordinary::{Results, read, write_ordinary};
use fastgate_base::fs::flock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The list's file in the project's store. A new shape takes a new name. Pruning takes the oldest
/// notes and this is none of them, because passes that rest on the list may outlive its last write.
const NAME: &str = "compiled-outside-v1.json";
/// The most paths kept for one target. Past it, only what its last build read stays.
const MOST: usize = 4096;

/// Paths are relative to the checkout's top, with forward slashes. One may name a folder the build
/// watches, which stands for all it holds.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compiled {
    targets: BTreeMap<String, BTreeSet<String>>,
}

impl Compiled {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &BTreeSet<String>)> {
        self.targets.iter().map(|(name, all)| (name.as_str(), all))
    }

    /// What the builds of `target` read.
    pub fn of(mut self, target: &str) -> impl Iterator<Item = String> {
        self.targets.remove(target).into_iter().flatten()
    }

    /// The first of `changed` that a build of `target` read.
    pub fn first<'a>(&self, target: &str, changed: &'a [String]) -> Option<&'a str> {
        let read = self.targets.get(target)?;
        let holds = |path: &&String| {
            let path = path.as_str();
            let above = path.match_indices('/').map(|(at, _)| &path[..at]);
            above.chain([path]).any(|name| read.contains(name))
        };
        changed.iter().find(holds).map(String::as_str)
    }

    /// Those of `changed` with a neighbour that `target` read: one in the same folder with the same
    /// ending. A tool that takes whole folders takes a new file there too.
    pub fn beside<'a>(&self, target: &str, changed: &'a [String]) -> impl Iterator<Item = &'a str> {
        let place = |path: &str| {
            let path = Path::new(path);
            Some((path.parent()?.to_owned(), path.extension()?.to_owned()))
        };
        let read = self.targets.get(target).into_iter().flatten();
        let read: HashSet<_> = read.filter_map(|path| place(path)).collect();
        let near = changed.iter().map(String::as_str);
        near.filter(move |path| place(path).is_some_and(|at| read.contains(&at)))
    }
}

impl Results {
    /// The project's list: one file read, or none when no build read such a file.
    pub fn compiled(&self) -> Compiled {
        read(&self.compiled_path()).hint().unwrap_or_default()
    }

    /// Adds what a build of `target` read, and returns the names that are new. A name stays when a
    /// later build no longer reads it, because another checkout's build still may. Runs that store
    /// at once take turns, and one that cannot take its turn adds nothing.
    pub fn keep_compiled(&self, target: &str, read_now: &BTreeSet<String>) -> Vec<String> {
        let new = |list: &Compiled| -> Vec<String> {
            let known = list.targets.get(target);
            let unknown = |path: &&String| !known.is_some_and(|known| known.contains(*path));
            read_now.iter().filter(unknown).cloned().collect()
        };
        if new(&self.compiled()).is_empty() {
            return Vec::new();
        }
        let path = self.compiled_path();
        let turn = flock::open_lock_file(&path.with_extension("lock"));
        let Ok(_turn) = turn.and_then(flock::FileLock::exclusive) else {
            return Vec::new();
        };
        let mut list = self.compiled();
        let added = new(&list);
        let kept = list.targets.entry(target.to_owned()).or_default();
        kept.extend(added.iter().cloned());
        if kept.len() > MOST {
            *kept = read_now.iter().take(MOST).cloned().collect();
        }
        let saved = serde_json::to_vec(&list)
            .map_err(std::io::Error::other)
            .and_then(|bytes| write_ordinary(&path, &bytes));
        if saved.is_ok() { added } else { Vec::new() }
    }

    fn compiled_path(&self) -> PathBuf {
        self.folder.join(NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::Compiled;
    use crate::ordinary::tests::Fixture;

    #[test]
    fn runs_that_store_at_once_lose_no_name() {
        let Fixture { store, .. } = &Fixture::new();
        std::thread::scope(|scope| {
            for run in 0..8 {
                scope.spawn(move || {
                    for file in 0..8 {
                        let read = [format!("docs/{run}-{file}")].into();
                        store.keep_compiled(&format!("t{}", run % 2), &read);
                    }
                });
            }
        });
        let list = store.compiled();
        let names: usize = list.iter().map(|(_, names)| names.len()).sum();
        assert_eq!((list.iter().count(), names), (2, 64));
    }

    #[test]
    fn a_changed_path_is_found_by_its_name_or_by_a_folder_above_it() {
        let paths = ["docs/guide.md".to_owned(), "proto".to_owned()];
        let list = Compiled {
            targets: [("t".to_owned(), paths.into())].into(),
        };
        let first = |path: &str| list.first("t", &[path.to_owned()]).is_some();
        assert!(first("docs/guide.md") && first("proto/a/b.proto") && first("proto"));
        assert!(!first("docs/other.md") && !first("prototype/a") && !first("docs"));
        assert!(list.first("u", &["proto".to_owned()]).is_none());
    }
}
