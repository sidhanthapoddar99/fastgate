//! Why a worker that the proof stops may get no index of the proof's rows, and which folders
//! hold most of the rows of a proof too large to index.

use super::Preparation;
use std::path::{Path, PathBuf};

/// Why the coordinator gave the workers no index of a proof's rows, so a worker that the proof
/// stops cannot name the changed paths.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Unindexed {
    /// The proof has more rows than one index holds.
    Large { rows: usize },
    /// Earlier proofs of this run spent the budget all indexes share.
    Spent { rows: usize, left: usize },
    /// Writing the index failed.
    Unwritten { error: String },
}

impl Preparation {
    /// The folders that hold the most rows: each holds at least an eighth of them, at most
    /// `DEPTH` names deep, and has no such folder inside it. Largest first. One pass over the
    /// sorted rows, holding only the folders open on the current path and those found heavy,
    /// at most eight for each depth.
    pub fn largest_folders(&self, most: usize) -> Vec<(PathBuf, usize)> {
        const DEPTH: usize = 4;
        let total = self.files.len() + self.directories.len();
        let floor = (total / 8).max(1);
        let mut open: Vec<(&Path, usize)> = Vec::with_capacity(DEPTH);
        let mut heavy: Vec<(&Path, usize)> = Vec::new();
        let mut folders: Vec<&Path> = Vec::with_capacity(DEPTH);
        for path in sorted(self.files.keys(), self.directories.keys()) {
            let depth = path.components().count();
            folders.clear();
            let above = path.ancestors().skip(1).enumerate();
            folders.extend(above.filter_map(|(up, folder)| {
                let at = depth - 1 - up;
                (1..=DEPTH).contains(&at).then_some(folder)
            }));
            folders.reverse();
            let kept = open
                .iter()
                .zip(&folders)
                .take_while(|((o, _), f)| o == *f)
                .count();
            for done in open.drain(kept..).rev() {
                keep_heavy(&mut heavy, floor, done);
            }
            open.extend(folders[kept..].iter().map(|folder| (*folder, 0)));
            open.iter_mut().for_each(|(_, rows)| *rows += 1);
        }
        for done in open.drain(..).rev() {
            keep_heavy(&mut heavy, floor, done);
        }
        let holds_heavy = |folder: &Path| {
            heavy
                .iter()
                .any(|(other, _)| *other != folder && other.starts_with(folder))
        };
        let mut found: Vec<_> = heavy
            .iter()
            .filter(|(folder, _)| !holds_heavy(folder))
            .map(|(folder, rows)| (folder.to_path_buf(), *rows))
            .collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(most);
        found
    }
}

/// Keeps a folder whose count of rows is closed when it holds at least `floor` of them.
fn keep_heavy<'a>(heavy: &mut Vec<(&'a Path, usize)>, floor: usize, folder: (&'a Path, usize)) {
    if folder.1 >= floor {
        heavy.push(folder);
    }
}

/// Two sorted runs of paths as one sorted run.
fn sorted<'a>(
    a: impl Iterator<Item = &'a Box<Path>>,
    b: impl Iterator<Item = &'a Box<Path>>,
) -> impl Iterator<Item = &'a Path> {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    std::iter::from_fn(move || match (a.peek(), b.peek()) {
        (Some(x), Some(y)) if y < x => b.next(),
        (Some(_), _) => a.next(),
        (None, _) => b.next(),
    })
    .map(|path| path.as_ref())
}
