//! Inspect dependency-store links before letting a lockfile stand in for installed bytes.

use super::{GitIgnored, refusal};
use crate::Unkeyable;
use fastgate_observe::{forbidden, probe};
use fastgate_select::{Compiled, RuleAction};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

mod dangling;
mod scan;
pub(in crate::declared) use scan::StoreRevision;
pub(super) use scan::inspect;

fn destination(root: &Path, link: &Path) -> Result<PathBuf, Unkeyable> {
    let resolved = root
        .join(link)
        .canonicalize()
        .map_err(|_| unreadable(link))?;
    let relative = internal(root, &resolved);
    relative.map(Path::to_owned).ok_or_else(|| {
        refusal(&format!(
            "dependency link {link:?} resolves outside the declared project or to a private path"
        ))
    })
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

pub(super) fn prove(
    root: &Path,
    links: &BTreeMap<PathBuf, PathBuf>,
    found: &BTreeSet<PathBuf>,
    pruned: &BTreeSet<PathBuf>,
    git_ignored: Option<&GitIgnored>,
    compiled: &Compiled,
    until: Instant,
) -> Result<(), Unkeyable> {
    let mut proven = BTreeSet::new();
    for (link, target) in links {
        if proven.insert(target)
            && !covered(root, target, found, pruned, git_ignored, compiled, until)?
        {
            return Err(refusal(&format!(
                "dependency link {link:?} points to {target:?}, which is not fully keyed"
            )));
        }
    }
    Ok(())
}

fn covered(
    root: &Path,
    target: &Path,
    found: &BTreeSet<PathBuf>,
    pruned: &BTreeSet<PathBuf>,
    git_ignored: Option<&GitIgnored>,
    compiled: &Compiled,
    until: Instant,
) -> Result<bool, Unkeyable> {
    if !found
        .range(target.to_owned()..)
        .next()
        .is_some_and(|path| path.starts_with(target))
    {
        return Ok(false);
    }
    let mut pending = vec![target.to_owned()];
    while let Some(path) = pending.pop() {
        probe::remaining(until).map_err(|_| unreadable(target))?;
        if path != target && pruned.contains(&path) {
            continue;
        }
        if !found.contains(&path) && git_ignored.is_some_and(|git| git.skip(&path, true)) {
            return Ok(false);
        }
        let kind = root
            .join(&path)
            .symlink_metadata()
            .map_err(|_| unreadable(&path))?
            .file_type();
        if kind.is_symlink() {
            let real = destination(root, &path)?;
            if !found.contains(&path) || !root.join(real).is_file() {
                return Ok(false);
            }
        } else if kind.is_dir() {
            for child in fs::read_dir(root.join(&path)).map_err(|_| unreadable(&path))? {
                probe::remaining(until).map_err(|_| unreadable(target))?;
                let child = child.map_err(|_| unreadable(&path))?;
                if child.file_name() != ".git" {
                    pending.push(path.join(child.file_name()));
                }
            }
        } else if !kind.is_file() || (!found.contains(&path) && !ignored(compiled, &path)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ignored(compiled: &Compiled, path: &Path) -> bool {
    path.to_str()
        .and_then(|path| compiled.rules().first(path))
        .is_some_and(|hit| matches!(compiled.model().rules[hit.rule].action, RuleAction::Ignore))
}

fn unreadable(path: &Path) -> Unkeyable {
    refusal(&format!(
        "dependency store path {path:?} could not be verified"
    ))
}
