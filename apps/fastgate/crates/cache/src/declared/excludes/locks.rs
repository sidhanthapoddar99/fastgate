//! The dependency declaration that covers an ignored store.

use super::{Store, refusal};
use crate::Unkeyable;
use fastgate_observe::{forbidden, probe};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

mod requirements;

pub(super) fn nearest(
    root: &Path,
    store: &Path,
    kind: Store,
    until: Instant,
) -> Result<Vec<PathBuf>, Unkeyable> {
    for parent in store.ancestors().skip(1) {
        let unreadable = |error| {
            refusal(&format!(
                "ignored dependency store `{}` has unverifiable dependency inputs ({error})",
                store.display()
            ))
        };
        probe::remaining(until).map_err(unreadable)?;
        let paths = match kind {
            Store::JavaScript => javascript(root, parent),
            Store::Python => python(root, parent, until),
        }
        .map_err(unreadable)?;
        if !paths.is_empty() {
            return Ok(paths);
        }
        if package_boundary(&root.join(parent), kind).map_err(unreadable)? {
            break;
        }
    }
    Err(refusal(&format!(
        "ignored dependency store `{}` has no covering lockfile",
        store.display()
    )))
}

fn javascript(root: &Path, parent: &Path) -> io::Result<Vec<PathBuf>> {
    let shrinkwrap = existing(root, parent, &["npm-shrinkwrap.json"])?;
    let mut paths = existing(
        root,
        parent,
        &["bun.lock", "bun.lockb", "pnpm-lock.yaml", "yarn.lock"],
    )?;
    if shrinkwrap.is_empty() {
        paths.extend(existing(root, parent, &["package-lock.json"])?);
    } else {
        paths.extend(shrinkwrap);
    }
    Ok(paths)
}

fn python(root: &Path, parent: &Path, until: Instant) -> io::Result<Vec<PathBuf>> {
    let locked = existing(root, parent, &["uv.lock", "poetry.lock", "Pipfile.lock"])?;
    if !locked.is_empty() {
        return Ok(locked);
    }
    let mut inputs = existing(root, parent, &["pyproject.toml"])?;
    if let Some(path) = existing(root, parent, &["requirements.txt"])?.pop() {
        inputs.extend(requirements::closure(root, path, until)?);
    }
    Ok(inputs)
}

fn package_boundary(dir: &Path, kind: Store) -> io::Result<bool> {
    let manifests: &[&str] = match kind {
        Store::JavaScript => &["package.json"],
        Store::Python => &["pyproject.toml", "setup.cfg", "setup.py", "Pipfile"],
    };
    for name in manifests {
        match dir.join(name).symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn existing(root: &Path, parent: &Path, names: &[&str]) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for name in names {
        let path = parent.join(name);
        match root.join(&path).symlink_metadata() {
            Ok(_) => {
                canonical_file(root, &path)?;
                found.push(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

fn canonical_file(root: &Path, path: &Path) -> io::Result<PathBuf> {
    if forbidden(path) {
        return Err(io::Error::other("a dependency input names a private path"));
    }
    let path = fs::canonicalize(root.join(path))?;
    if !path.starts_with(root) || forbidden(&path) || !path.metadata()?.is_file() {
        return Err(io::Error::other(
            "a dependency input is outside the project or is not a regular file",
        ));
    }
    Ok(path)
}
