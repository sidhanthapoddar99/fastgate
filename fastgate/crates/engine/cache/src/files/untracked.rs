//! The folders of the trees that Git names whole because it tracks nothing in them.

use super::Files;
use super::ignored::Entries;
use fastgate_base::fs::windows_rules::Input;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Adds to `dirs` each folder of these trees that `enter` accepts. Such a tree can hold empty
/// folders, which are in none of Git's lists. `None` when a folder could not be read, or not before
/// `until`.
pub(super) fn untracked_folders(
    files: &Files,
    entries: &Entries,
    until: Instant,
    enter: impl Fn(&Path) -> bool,
    dirs: &mut BTreeSet<PathBuf>,
) -> Option<()> {
    if files.trees.iter().all(|tree| tree.folders.is_empty()) {
        return Some(());
    }
    let hidden: BTreeSet<_> = entries
        .iter()
        .filter_map(|(p, folder)| folder.then_some(Path::new(p)))
        .collect();
    let mut todo = Vec::new();
    for tree in &files.trees {
        todo.extend(tree.folders.iter().map(|p| Path::new(&tree.prefix).join(p)));
    }
    while let Some(path) = todo.pop() {
        in_time(until)?;
        if hidden.contains(path.as_path())
            || fastgate_base::forbidden(&path)
            || !enter(&path)
            || files.nested.contains(path.to_str()?)
        {
            continue;
        }
        let here = files.root.join(&path);
        let meta = std::fs::symlink_metadata(&here).ok()?;
        if !meta.is_dir() || Input::of(&meta) == Input::Redirect {
            return None;
        }
        if crate::outputs::tagged(&here) {
            continue;
        }
        todo.extend(folders_in(&here, &path, until)?);
        dirs.insert(path);
    }
    Some(())
}

/// The folders in `here`, which lies at `path` below the checkout's top.
fn folders_in(here: &Path, path: &Path, until: Instant) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    for child in std::fs::read_dir(here).ok()? {
        in_time(until)?;
        let child = child.ok()?;
        if child.file_type().ok()?.is_dir() && child.file_name() != ".git" {
            found.push(path.join(child.file_name()));
        }
    }
    Some(found)
}

fn in_time(until: Instant) -> Option<()> {
    (Instant::now() < until).then_some(())
}
