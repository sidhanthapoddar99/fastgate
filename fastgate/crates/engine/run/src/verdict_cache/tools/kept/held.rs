//! Whether an earlier answer still rests on what it did: its files are ones that the look at the
//! checkout holds, and nothing the look cannot see lies in the folders it was made from.

use crate::language::SettledAnswer;
use fastgate_cache::files::{Files, Kind, ignored::Entries};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether the look `files` holds the plain file at `path`: neither `path` nor its resolved target
/// is a private credential path, no ancestor inside the checkout is a symlink or reparse point,
/// and the look lists and hashed it (so Git does not ignore it and any edit advances the look).
pub(in super::super) fn holds(files: &Files, path: &Path) -> bool {
    if fastgate_base::forbidden(path) {
        return false;
    }
    let raw_inside = path.strip_prefix(files.root()).ok();
    if let Some(inside) = raw_inside
        && !fastgate_base::fs::inspect::regular(files.root(), inside).unwrap_or(false)
    {
        return false;
    }
    let Ok(real) = fastgate_base::path::canonical(path) else {
        return false;
    };
    if fastgate_base::forbidden(&real) {
        return false;
    }
    let Ok(inside) = real.strip_prefix(files.root()) else {
        return false;
    };
    if raw_inside != Some(inside)
        && !fastgate_base::fs::inspect::regular(files.root(), inside).unwrap_or(false)
    {
        return false;
    }
    files
        .file(inside)
        .is_some_and(|state| state.kind == Kind::File)
}

/// Whether no target reads a path of the checkout, a folder or a file, because the project's own
/// rules leave it out.
pub(in super::super) type LeftOut<'a> = dyn Fn(&str, bool) -> bool + 'a;

/// Whether every file and module folder named by a settled answer still holds under `files` and
/// both the earlier and current Git-ignored inventories.
pub(in super::super) fn holds_answer(
    files: &Files,
    before_ignored: Option<&Entries>,
    after_ignored: impl FnOnce() -> Option<Arc<Entries>>,
    (answer, left_out): (&SettledAnswer, &LeftOut<'_>),
) -> bool {
    if !answer.files.iter().all(|path| holds(files, path)) {
        return false;
    }
    if answer.folders.is_empty() && answer.whole.is_empty() {
        return true;
    }
    let (Some(before), Some(after)) = (before_ignored, after_ignored()) else {
        return false;
    };
    let undisturbed = |places: &[PathBuf], affects: fn(&str) -> bool, counts: &Counts<'_>| {
        let Some(dirs) = resolve_folders(files.root(), places) else {
            return false;
        };
        let unexpected = |entries| {
            has_unexpected_ignored(files.root(), &dirs, entries, (&answer.outputs, counts))
        };
        let omitted = |dir: &String| files.has_omitted_under(dir, affects);
        !dirs.iter().any(omitted) && !unexpected(before) && !unexpected(&after)
    };
    // What the project's own rules leave out is no input, whatever a tool finds in it.
    let counts = |path: &str, below: &str, is_folder| {
        !(answer.skip_ignored)(below, is_folder) && !left_out(path, is_folder)
    };
    undisturbed(&answer.folders, answer.omitted_affects, &counts)
        && undisturbed(&answer.whole, |_| true, &|_, _, _| true)
}

/// Whether an ignored entry counts, by its path in the checkout, its path below the watched folder
/// and whether it is a folder.
type Counts<'a> = dyn Fn(&str, &str, bool) -> bool + 'a;

fn resolve_folders(root: &Path, folders: &[PathBuf]) -> Option<Vec<String>> {
    folders
        .iter()
        .map(|folder| {
            let real = fastgate_base::path::canonical(folder).ok()?;
            let rel = real.strip_prefix(root).ok()?;
            fastgate_base::path::slashes(rel)
        })
        .collect()
}

fn has_unexpected_ignored(
    root: &Path,
    dirs: &[String],
    entries: &Entries,
    (outputs, counts): (&[PathBuf], &Counts<'_>),
) -> bool {
    let out_prefixes: Vec<String> = outputs
        .iter()
        .filter_map(|out| {
            let resolved = fastgate_base::path::canonical(out).unwrap_or_else(|_| out.clone());
            let rel = resolved.strip_prefix(root).ok()?;
            let text = fastgate_base::path::slashes(rel)?;
            (!text.is_empty()).then_some(text)
        })
        .collect();
    dirs.iter().any(|dir| {
        entries.iter().any(|(path, is_folder)| {
            let under_dir = dir.is_empty()
                || path == dir
                || path_within(path, dir)
                || (is_folder && path_within(dir, path));
            if !under_dir {
                return false;
            }
            if out_prefixes
                .iter()
                .any(|out| path == out || path_within(path, out))
            {
                return false;
            }
            let rel_to_dir = if dir.is_empty() {
                path
            } else {
                path.strip_prefix(dir.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or(path)
            };
            counts(path, rel_to_dir, is_folder)
        })
    })
}

fn path_within(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}
