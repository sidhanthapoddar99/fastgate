//! The worktrees whose build folders are measured.

use crate::doc::{Part, QueueView};
use crate::read::history;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The worktrees in view, each with the project that named it: the folder itself, every run and
/// waiting run, and the newest runs the store keeps.
pub(super) fn roots(
    folder: &std::path::Path,
    queue: &Part<QueueView>,
    read: Option<&history::Read>,
) -> BTreeMap<PathBuf, String> {
    let mut roots = BTreeMap::new();
    if let Some(read) = read {
        for (worktree, project) in &read.worktrees {
            roots.insert(PathBuf::from(worktree), project.clone());
        }
    }
    if let Some(q) = queue.read() {
        for r in &q.running {
            roots.insert(r.worktree.clone(), r.project.clone());
        }
        for w in &q.waiting {
            roots.insert(w.worktree.clone(), w.project.clone());
        }
    }
    if let Ok(top) = fastgate_workspace::git::Repo::open(folder).map(|r| r.top) {
        roots.entry(top).or_insert_with(String::new);
    }
    roots.retain(|path, _| path.is_absolute());
    roots
}
