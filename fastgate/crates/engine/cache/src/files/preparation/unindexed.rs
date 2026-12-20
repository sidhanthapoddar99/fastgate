//! Why a worker that the proof stops may get no index of the proof's rows, and which folders
//! hold most of the rows of a proof too large to index.

use super::Preparation;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Why the coordinator gave the workers no index of a proof's rows, so a worker that the proof
/// stops cannot name the changed paths.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Unindexed {
    /// The proof has more rows than one index holds; `largest` names the folders that hold most.
    Large {
        rows: usize,
        largest: Vec<(String, usize)>,
    },
    /// Earlier proofs of this run spent the budget all indexes share.
    Spent { rows: usize, left: usize },
    /// Writing the index failed.
    Unwritten { error: String },
}

impl Preparation {
    /// The folders that hold most of the rows: each holds at least an eighth of them, at most
    /// `DEPTH` names deep, and has no such folder inside it. Largest first.
    pub fn largest_folders(&self, most: usize) -> Vec<(PathBuf, usize)> {
        const DEPTH: usize = 4;
        let mut counts: BTreeMap<&Path, usize> = BTreeMap::new();
        let mut total = 0;
        for path in self.files.keys().chain(self.directories.keys()) {
            total += 1;
            for folder in path.ancestors().skip(1) {
                let depth = folder.components().count();
                if depth > 0 && depth <= DEPTH {
                    *counts.entry(folder).or_default() += 1;
                }
            }
        }
        let floor = (total / 8).max(1);
        let heavy: Vec<_> = counts.into_iter().filter(|(_, n)| *n >= floor).collect();
        let deepest = heavy.iter().filter(|(folder, _)| {
            !heavy
                .iter()
                .any(|(other, _)| other != folder && other.starts_with(folder))
        });
        let mut found: Vec<_> = deepest.map(|(f, n)| (f.to_path_buf(), *n)).collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(most);
        found
    }
}
