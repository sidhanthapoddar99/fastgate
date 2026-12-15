//! The files a Rust target's doctests may read by a plain path, so that one Git ignores counts too.
//! rustdoc builds the crate and each example as programs of their own and records no file they
//! read, so a target that runs doctests leaves the reads table nothing to narrow by, and its key
//! counts every tracked file by content. Git-ignored files count only in the packages and where
//! fastgate is told, so the files below join the key as they are: each plain path that
//! `include!`, `include_str!` or `include_bytes!` names in a local library's sources, as
//! `#[doc = include_str!("../README.md")]` does. A path that a macro makes, or a file macro under
//! another name, cannot be named from the text; such a file counts as any test's read does.

use crate::metadata::graph::Package;
use fastgate_reuse::rust::docs;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Why the table narrows nothing for a target that runs doctests.
pub(crate) const UNLISTED: &str = "rustdoc records no file that a doctest reads";

/// The kinds of target that can export macros to another package's doctests.
const LIBRARIES: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

/// The files outside the packages that the libraries of `local`, each package with its folder,
/// name by a plain path, when any of them runs doctests. Every library among them is read, because
/// a macro one exports can bring a file into another's docs.
pub(crate) fn scan(local: &[(&Package, PathBuf)]) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    let targets = || {
        local.iter().flat_map(|(package, folder)| {
            package
                .targets
                .iter()
                .map(move |target| (*package, folder, target))
        })
    };
    if !targets().any(|(_, _, target)| target.doctest) {
        return files;
    }
    let library = |kind: &String| LIBRARIES.contains(&kind.as_str());
    for (package, folder, target) in targets().filter(|(_, _, it)| it.kind.iter().any(library)) {
        let mut sources = BTreeSet::new();
        if let Some(top) = source(package, folder, &target.src_path).parent() {
            walk(top, &mut sources);
        }
        for source in &sources {
            named(folder, source, &mut files);
        }
    }
    files
}

/// The library's source at `source`, placed in the package's folder `folder`, which is resolved,
/// when it lies there, as Cargo's paths may name the folder another way.
fn source(package: &Package, folder: &Path, source: &Path) -> PathBuf {
    let (manifest, source) = (lexical(&package.manifest_path), lexical(source));
    let inside = manifest
        .parent()
        .and_then(|at| source.strip_prefix(at).ok());
    inside.map_or(source.clone(), |inside| folder.join(inside))
}

/// Every Rust source below `at`, but in a Git folder, a build folder, which Cargo marks with
/// `CACHEDIR.TAG`, or the folder of another package. A link is not followed, and a folder that
/// cannot be read adds nothing.
fn walk(at: &Path, sources: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(at) else {
        return;
    };
    for entry in entries.flatten() {
        let (Ok(kind), path) = (entry.file_type(), entry.path()) else {
            continue;
        };
        if kind.is_dir() {
            let skipped = entry.file_name() == ".git"
                || path.join("CACHEDIR.TAG").exists()
                || path.join("Cargo.toml").exists();
            if !skipped {
                walk(&path, sources);
            }
        } else if kind.is_file() && path.extension().is_some_and(|it| it == "rs") {
            sources.insert(path);
        }
    }
}

/// Adds each file that `source` names by a plain path, and that lies outside `folder`, whose
/// files count already, to `files`, where it really lies. A file that is not there, or that
/// fastgate may not read, adds nothing.
fn named(folder: &Path, source: &Path, files: &mut BTreeSet<PathBuf>) {
    let Ok(text) = std::fs::read_to_string(source) else {
        return;
    };
    let (Some(base), true) = (source.parent(), docs::mentions(&text)) else {
        return;
    };
    for path in docs::included(&text).unwrap_or_default() {
        let Ok(real) = fastgate_base::path::canonical(lexical(&base.join(path))) else {
            continue;
        };
        if real.is_file() && !fastgate_base::forbidden(&real) && !real.starts_with(folder) {
            files.insert(real);
        }
    }
}

/// `path` with each `.` dropped and each `..` taking off the name before it, without asking the
/// file system.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests;
