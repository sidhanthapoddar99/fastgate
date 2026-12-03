//! Collects the paths the reuse attempt can enrol before the tool runs.

use crate::{Refusal, Roots};
use fastgate_answer::{Kind, Refused, Root as Pinned};
use fastgate_tree::{Label, Shape, forbidden};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Inventories already gathered for an attempt. Relative paths use the checkout as their base.
/// Ignored directory markers are relative, with `/` reserved for the checkout itself.
#[derive(Default)]
pub struct Enrolment<'a> {
    pub candidates: &'a [&'a Shape],
    pub stored_shapes: &'a [&'a Shape],
    pub changed: &'a [PathBuf],
    pub launch: &'a [PathBuf],
    pub tracked: &'a [PathBuf],
    pub ignored_dirs: &'a [PathBuf],
}

/// Unions likely inputs by their absolute paths. The attempt performs the guarded reads. Only
/// ignored directories that a shape entered or listed are enumerated, without following directory
/// links.
pub fn enrol(roots: &Roots, inputs: Enrolment<'_>) -> Result<BTreeSet<PathBuf>, Refusal> {
    let mut paths = BTreeSet::new();
    for shape in inputs.candidates {
        for id in shape.labels() {
            if let Some(path) = rebase(roots, &shape.label(id)) {
                include(&mut paths, path);
            }
        }
    }
    for path in inputs
        .changed
        .iter()
        .chain(inputs.launch)
        .chain(inputs.tracked)
    {
        include(&mut paths, roots.checkout().join(path));
    }
    for name in inputs.ignored_dirs {
        let root = ignored_path(roots.checkout(), name)?;
        if !forbidden(&root) && entered(roots, &inputs, &root)? {
            add_ignored(&root, &mut paths)?;
        }
    }
    Ok(paths)
}

fn rebase(roots: &Roots, label: &Label) -> Option<PathBuf> {
    let root = roots.place(label.root())?;
    let bytes = label.path();
    let relative = OsStr::from_bytes(&bytes);
    Some(if relative.is_empty() {
        root.to_owned()
    } else {
        root.join(relative)
    })
}

fn include(paths: &mut BTreeSet<PathBuf>, path: PathBuf) {
    if !forbidden(&path) {
        paths.insert(path);
    }
}

fn ignored_path(checkout: &Path, name: &Path) -> Result<PathBuf, Refusal> {
    if name == Path::new("/") {
        return Ok(checkout.to_owned());
    }
    if name.is_absolute() || name.components().any(|part| part == Component::ParentDir) {
        return Err(no_answer(name, Refused::NotALabel));
    }
    let mut path = checkout.to_owned();
    for part in name.components() {
        if let Component::Normal(part) = part {
            path.push(part);
        }
    }
    Ok(path)
}

fn entered(roots: &Roots, inputs: &Enrolment<'_>, path: &Path) -> Result<bool, Refusal> {
    let label = roots.label(path)?;
    Ok(inputs
        .candidates
        .iter()
        .chain(inputs.stored_shapes)
        .any(|shape| {
            shape
                .find(&label)
                .is_some_and(|id| shape.ask(id).has_child())
        }))
}

fn add_ignored(directory: &Path, paths: &mut BTreeSet<PathBuf>) -> Result<(), Refusal> {
    let root = match Pinned::pin(directory) {
        Ok(root) => root,
        Err(Refused::Errno(Errno::NOENT)) => return Ok(()),
        Err(why) => return Err(no_answer(directory, why)),
    };
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let entries = match root.list(&folder) {
            Ok(entries) => entries,
            Err(Refused::Errno(Errno::NOENT)) => continue,
            Err(why) => return Err(no_answer(&directory.join(&folder), why)),
        };
        for entry in entries.raw() {
            if matches!(entry.name(), b"." | b"..") {
                continue;
            }
            let label = folder.join(OsStr::from_bytes(entry.name()));
            add_entry(&root, entry.kind(), label, &mut folders, paths)?;
        }
    }
    Ok(())
}

fn add_entry(
    root: &Pinned,
    kind: Option<Kind>,
    label: PathBuf,
    folders: &mut Vec<PathBuf>,
    paths: &mut BTreeSet<PathBuf>,
) -> Result<(), Refusal> {
    let path = root.path().join(&label);
    if forbidden(&path) {
        return Ok(());
    }
    let kind = match kind {
        Some(kind) => kind,
        None => match root.stat(&label) {
            Ok(stamp) => stamp.kind(),
            Err(Refused::Errno(Errno::NOENT)) => return Ok(()),
            Err(why) => return Err(no_answer(&path, why)),
        },
    };
    match kind {
        Kind::Directory => folders.push(label),
        Kind::File | Kind::Link => {
            paths.insert(path);
        }
        _ => {}
    }
    Ok(())
}

fn no_answer(path: &Path, why: Refused) -> Refusal {
    Refusal::NoAnswer {
        path: path.to_owned(),
        why,
    }
}

#[cfg(test)]
mod tests;
