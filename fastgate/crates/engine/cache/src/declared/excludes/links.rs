//! The folders and files of the checkout that links in a dependency store lead to, for the hints
//! of `fastgate check`.

use super::refusal;
use crate::{Unkeyable, probe};
use fastgate_base::forbidden;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const MAX_ENTRIES: usize = 100_000;

/// Each path of the checkout outside `store` that the store itself, or a link in it, leads to. A
/// link that is broken or leaves the checkout leads to no input, so it is passed over.
pub(super) fn sources(
    root: &Path,
    store: &Path,
    until: Instant,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let unread = |_| unreadable(store);
    let path = root.join(store);
    let real = fastgate_base::path::canonical(&path).map_err(unread)?;
    let resolved = internal(root, &real).ok_or_else(|| unreadable(store))?;
    let mut found = BTreeSet::new();
    if path.symlink_metadata().map_err(unread)?.is_symlink() {
        found.insert(resolved.to_owned());
    }
    let mut entries_left = MAX_ENTRIES;
    let mut pending = vec![real.clone()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).map_err(unread)? {
            probe::remaining(until).map_err(unread)?;
            entries_left = entries_left
                .checked_sub(1)
                .ok_or_else(|| unreadable(store))?;
            let entry = entry.map_err(unread)?;
            let kind = entry.file_type().map_err(unread)?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_symlink()
                && let Ok(target) = fastgate_base::path::canonical(entry.path())
                && !target.starts_with(&real)
            {
                found.extend(internal(root, &target).map(Path::to_owned));
            }
        }
    }
    Ok(found)
}

pub(in crate::declared) fn verify_workspace_file(
    root: &Path,
    link: &Path,
) -> Result<(), Unkeyable> {
    let resolved = fastgate_base::path::canonical(root.join(link)).map_err(|_| unreadable(link))?;
    if internal(root, &resolved).is_none() || !resolved.is_file() {
        return Err(refusal(&format!(
            "workspace link {link:?} does not resolve to a file inside the declared project"
        )));
    }
    Ok(())
}

fn internal<'a>(root: &Path, resolved: &'a Path) -> Option<&'a Path> {
    let path = resolved.strip_prefix(root).ok()?;
    let private = forbidden(path) || path.components().any(|part| part.as_os_str() == ".git");
    (!path.as_os_str().is_empty() && !private).then_some(path)
}

fn unreadable(path: &Path) -> Unkeyable {
    refusal(&format!(
        "dependency store path {path:?} could not be verified"
    ))
}
