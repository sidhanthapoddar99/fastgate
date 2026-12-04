//! Inspect dependency-store links before letting a lockfile stand in for installed bytes.

use super::refusal;
use crate::Unkeyable;
use fastgate_process::forbidden;
use std::path::Path;

mod dangling;
mod revision;
mod scan;
pub(in crate::declared) use revision::StoreRevision;
pub(super) use scan::{StorePurpose, inspect};

pub(in crate::declared) fn verify_workspace_file(
    root: &Path,
    link: &Path,
) -> Result<(), Unkeyable> {
    let resolved = root
        .join(link)
        .canonicalize()
        .map_err(|_| unreadable(link))?;
    if internal(root, &resolved).is_none() || !resolved.is_file() {
        return Err(refusal(&format!(
            "workspace link {link:?} does not resolve to a file inside the declared project"
        )));
    }
    Ok(())
}

fn internal<'a>(root: &Path, resolved: &'a Path) -> Option<&'a Path> {
    resolved
        .strip_prefix(root)
        .ok()
        .filter(|path| !path.as_os_str().is_empty() && !private(path))
}

fn private(path: &Path) -> bool {
    forbidden(path) || path.components().any(|part| part.as_os_str() == ".git")
}

fn unreadable(path: &Path) -> Unkeyable {
    refusal(&format!(
        "dependency store path {path:?} could not be verified"
    ))
}
