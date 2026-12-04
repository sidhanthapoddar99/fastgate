//! Inspect dependency-store links before letting a lockfile stand in for installed bytes.

use super::refusal;
use crate::{Unkeyable, input::InputStamp};
use fastgate_exec::forbidden;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod dangling;
mod revision;
#[cfg(target_os = "linux")]
mod scan;
#[cfg(not(target_os = "linux"))]
#[path = "links/portable.rs"]
mod scan;
pub(in crate::declared) use revision::StoreRevision;
pub(super) use scan::inspect;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::declared) enum StorePurpose {
    Key,
    Discover,
}

pub(super) struct StoreScan {
    pub revision: StoreRevision,
    pub links: BTreeMap<PathBuf, InputStamp>,
    pub source_links: BTreeMap<PathBuf, PathBuf>,
    pub interpreters: BTreeSet<PathBuf>,
}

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
