//! The project's own files as a plan leaves them, before any of them is written.

use super::{Planned, project, shown_path};
use crate::config::load::boundary_file;
use crate::config::load::folder::Part;
use fastgate_diag::Diagnostic;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Vec<Diagnostic>>;

/// `files` and every boundary file, those that the plan makes too.
pub(super) fn documents(
    root: &Path,
    files: &[PathBuf],
    changes: &[Planned],
    in_folder: bool,
) -> Result<BTreeSet<PathBuf>> {
    let mut docs: BTreeSet<_> = files.iter().cloned().collect();
    if in_folder {
        let boundary = |path: &PathBuf| Part::of(root, path) == Some(Part::Boundary);
        docs.extend(
            project::entries(&root.join(boundary_file::FOLDER))?
                .into_iter()
                .filter(boundary),
        );
        docs.extend(changes.iter().map(|c| c.path.clone()).filter(boundary));
    }
    Ok(docs)
}

/// Read the result of any prior conversion, retaining the original for the diff and write check.
pub(super) fn current(path: &Path, changes: &[Planned]) -> Result<Option<String>> {
    match changes.iter().find(|change| change.path == path) {
        Some(change) => Ok(change.new_text.clone()),
        None => project::existing(path),
    }
}

/// Plans `text` for the file at `path`, which held `old`.
pub(super) fn replace(
    root: &Path,
    path: &Path,
    mut old: Option<String>,
    text: String,
    changes: &mut Vec<Planned>,
) {
    if old.as_ref() == Some(&text) {
        return;
    }
    if let Some(index) = changes.iter().position(|c| c.path == path) {
        old = changes.remove(index).old_text;
    }
    let shown = shown_path(root, path);
    changes.push(Planned::new(
        path.into(),
        &shown.to_string_lossy(),
        old,
        Some(text),
    ));
}
