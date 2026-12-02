//! Inspect dependency-store links before letting a lockfile stand in for installed bytes.

use super::{Store, refusal};
use crate::Unkeyable;
use fastgate_observe::{forbidden, probe};
use fastgate_select::{Compiled, RuleAction};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn inspect(
    root: &Path,
    store: &Path,
    kind: Store,
    until: Instant,
) -> Result<BTreeMap<PathBuf, PathBuf>, Unkeyable> {
    let path = root.join(store);
    let mut links = BTreeMap::new();
    let meta = path.symlink_metadata().map_err(|_| unreadable(store))?;
    if meta.is_symlink() {
        links.insert(store.to_owned(), destination(root, store)?);
    }
    scan_children(root, store, Some(kind), until, &mut links)?;
    Ok(links)
}

fn scan_children(
    root: &Path,
    dir: &Path,
    descend: Option<Store>,
    until: Instant,
    links: &mut BTreeMap<PathBuf, PathBuf>,
) -> Result<(), Unkeyable> {
    let children = fs::read_dir(root.join(dir)).map_err(|_| unreadable(dir))?;
    for entry in children {
        probe::remaining(until).map_err(|_| unreadable(dir))?;
        let entry = entry.map_err(|_| unreadable(dir))?;
        let path = dir.join(entry.file_name());
        let file_type = entry.file_type().map_err(|_| unreadable(&path))?;
        if file_type.is_symlink() {
            links.insert(path.clone(), destination(root, &path)?);
        } else if file_type.is_dir()
            && descend.is_some_and(|kind| match kind {
                Store::JavaScript => entry.file_name().as_encoded_bytes().starts_with(b"@"),
                Store::Python => true,
            })
        {
            scan_children(root, &path, None, until, links)?;
        }
    }
    Ok(())
}

fn destination(root: &Path, link: &Path) -> Result<PathBuf, Unkeyable> {
    let resolved = root
        .join(link)
        .canonicalize()
        .map_err(|_| unreadable(link))?;
    let relative = resolved.strip_prefix(root).ok().filter(|path| {
        !path.as_os_str().is_empty()
            && !forbidden(path)
            && !path.components().any(|part| part.as_os_str() == ".git")
    });
    relative.map(Path::to_owned).ok_or_else(|| {
        refusal(&format!(
            "dependency link {link:?} resolves outside the declared project or to a private path"
        ))
    })
}

pub(super) fn prove(
    root: &Path,
    links: &BTreeMap<PathBuf, PathBuf>,
    found: &BTreeSet<PathBuf>,
    pruned: &BTreeSet<PathBuf>,
    compiled: &Compiled,
    until: Instant,
) -> Result<(), Unkeyable> {
    let mut proven = BTreeSet::new();
    for (link, target) in links {
        if proven.insert(target) && !covered(root, target, found, pruned, compiled, until)? {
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
