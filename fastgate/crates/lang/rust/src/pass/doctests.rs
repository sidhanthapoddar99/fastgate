//! What the doctests of a Rust target's own packages read outside their folders. No dependency file
//! names it, so each file that a doc block or a doc attribute includes by a plain path counts by
//! content. The scan reads each library's own source folder and accepts only what it understands
//! in full. Anything else means the doctests' reads cannot be listed: a link among the sources, a
//! library whose source lies outside its package, an `include!`, a macro in a doc attribute, or a
//! module it cannot place.

use crate::metadata::graph::Package;
use fastgate_reuse::rust::docs::{self, Read};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// The files outside the packages that the doctests of `local`, each package with its folder,
/// read; or why they cannot all be listed.
pub(crate) fn scan(local: &[(&Package, PathBuf)]) -> Result<BTreeSet<PathBuf>, String> {
    let mut files = BTreeSet::new();
    for (package, folder) in local {
        for target in package.targets.iter().filter(|target| target.doctest) {
            let place = |why: String| format!("the doctests of `{}`: {why}", package.name);
            let source = fastgate_base::path::canonical(&target.src_path)
                .map_err(|why| place(format!("{} ({why})", target.src_path.display())))?;
            let top = source.parent().filter(|top| top.starts_with(folder));
            let top = top.ok_or_else(|| place("its library lies outside its package".into()))?;
            library(folder, top, &mut files).map_err(place)?;
        }
    }
    Ok(files)
}

/// Adds what the docs of the library whose sources lie in `top` read outside `folder` to `files`.
fn library(folder: &Path, top: &Path, files: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let mut sources = BTreeSet::new();
    walk(top, &mut sources)?;
    for source in &sources {
        file(folder, source, &sources, files)?;
    }
    Ok(())
}

/// Every Rust source below `at`: not in a Git folder, a build folder, which Cargo marks with
/// `CACHEDIR.TAG`, or the folder of another package. A link there is an error, because what it
/// leads to can change while no file below `at` does.
fn walk(at: &Path, sources: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let failed = |why: std::io::Error| format!("{} could not be read ({why})", at.display());
    for entry in std::fs::read_dir(at).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        let path = entry.path();
        if kind.is_symlink() {
            return Err(format!("{} is a link", path.display()));
        }
        if kind.is_dir() {
            let skipped = entry.file_name() == ".git"
                || path.join("CACHEDIR.TAG").exists()
                || path.join("Cargo.toml").exists();
            if !skipped {
                walk(&path, sources)?;
            }
        } else if kind.is_file() && path.extension().is_some_and(|it| it == "rs") {
            sources.insert(path);
        }
    }
    Ok(())
}

/// Adds what the docs of `source` read outside `folder` to `files`. rustc refuses a source that is
/// not UTF-8, so such a file is no module and has no docs.
fn file(
    folder: &Path,
    source: &Path,
    sources: &BTreeSet<PathBuf>,
    files: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let text = match std::fs::read_to_string(source) {
        Ok(text) => text,
        Err(why) if why.kind() == std::io::ErrorKind::InvalidData => return Ok(()),
        Err(why) => return Err(format!("{} could not be read ({why})", source.display())),
    };
    if !docs::mentions(&text) {
        return Ok(());
    }
    let shown = source.display();
    let found = docs::reads(&text).ok_or_else(|| format!("{shown} could not be read as Rust"))?;
    let base = source
        .parent()
        .ok_or_else(|| format!("{shown} has no folder"))?;
    for read in found {
        match read {
            Read::Unknown(why) => return Err(format!("{why} in {shown}")),
            Read::Doctest(path) => counted(folder, &base.join(path), files)?,
            Read::Docs(path) => {
                let path = base.join(path);
                counted(folder, &path, files)?;
                let text = std::fs::read_to_string(&path).map_err(|why| why.to_string())?;
                if !docs::in_text(&text).is_empty() {
                    return Err(format!("{} names files of its own", path.display()));
                }
            }
            Read::Module(path) if sources.contains(&lexical(&base.join(&path))) => {}
            Read::Module(path) => return Err(format!("{shown} places a module at {path}")),
        }
    }
    Ok(())
}

/// Adds the file at `path` to `files` when it lies outside `folder`, whose files count already. An
/// error for a file that is absent, not a regular file or private, or reached through a link,
/// which can move while the file stays.
fn counted(folder: &Path, path: &Path, files: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let plain = lexical(path);
    let shown = plain.display();
    let real = fastgate_base::path::canonical(&plain).map_err(|why| format!("{shown}: {why}"))?;
    if real != plain || !real.is_file() || fastgate_base::forbidden(&real) {
        return Err(format!("{shown} is no plain file that fastgate may read"));
    }
    if !real.starts_with(folder) {
        files.insert(real);
    }
    Ok(())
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
