//! What the doctests of a Rust target's own packages read outside their folders. No dependency file
//! names it, so each file a doc block or a doc attribute names counts by content, and a package
//! whose docs read what nobody can name has to say in the reads table what it reads.

use fastgate_reuse::rust::docs::{self, Read};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// What the docs of the packages read.
#[derive(Default)]
pub(super) struct Reach {
    /// Files outside the package folders, each one that a doctest reads.
    pub(super) files: BTreeSet<PathBuf>,
    /// The packages whose docs read what nobody can name.
    pub(super) unknown: BTreeSet<String>,
}

/// What the docs of each package read, given by its name and its canonical folder.
pub(super) fn scan<'p>(packages: impl IntoIterator<Item = (&'p str, &'p Path)>) -> Reach {
    let mut reach = Reach::default();
    for (name, folder) in packages {
        if !package(folder, &mut reach.files) {
            reach.unknown.insert(name.to_owned());
        }
    }
    reach
}

/// Adds the files outside `folder` that its sources' docs read to `files`. False when a read cannot
/// be named, or a source cannot be read.
fn package(folder: &Path, files: &mut BTreeSet<PathBuf>) -> bool {
    let mut sources = Vec::new();
    walk(folder, &mut sources).is_ok() && sources.iter().all(|source| file(folder, source, files))
}

/// Every Rust source below `at`, without following a link: not in a Git folder, a build folder,
/// which Cargo marks with `CACHEDIR.TAG`, or the folder of another package.
fn walk(at: &Path, sources: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(at)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            let skipped = entry.file_name() == ".git"
                || path.join("CACHEDIR.TAG").exists()
                || path.join("Cargo.toml").exists();
            if !skipped {
                walk(&path, sources)?;
            }
        } else if kind.is_file() && path.extension().is_some_and(|it| it == "rs") {
            sources.push(path);
        }
    }
    Ok(())
}

/// Adds what the docs of `source` read outside `folder` to `files`. False when one read cannot be
/// named. rustc refuses a source that is not UTF-8, so such a file is no module and has no docs.
fn file(folder: &Path, source: &Path, files: &mut BTreeSet<PathBuf>) -> bool {
    let text = match std::fs::read_to_string(source) {
        Ok(text) => text,
        Err(why) => return why.kind() == std::io::ErrorKind::InvalidData,
    };
    if !docs::mentions(&text) {
        return true;
    }
    let (Some(found), Some(base)) = (docs::reads(&text), source.parent()) else {
        return false;
    };
    found.into_iter().all(|read| match read {
        Read::Unknown => false,
        Read::Doctest(path) => counted(folder, &base.join(path), files),
        Read::Docs(path) => {
            // Where rustdoc looks for a file that such a text's doc blocks name is not settled
            // here, so any one of them is a read nobody can name.
            let path = base.join(path);
            let text = std::fs::read_to_string(&path);
            counted(folder, &path, files) && text.is_ok_and(|text| docs::in_text(&text).is_empty())
        }
    })
}

/// Whether the key counts the file at `path` by content: one below `folder`, or one outside it
/// with no link on the way, which joins `files`. A file that is absent, not a regular file or
/// private, or one reached through a link, which can move without the file changing, is not.
fn counted(folder: &Path, path: &Path, files: &mut BTreeSet<PathBuf>) -> bool {
    let plain = lexical(path);
    let Ok(real) = fastgate_base::path::canonical(&plain) else {
        return false;
    };
    if real != plain || !real.is_file() || fastgate_base::forbidden(&real) {
        return false;
    }
    if !real.starts_with(folder) {
        files.insert(real);
    }
    true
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
