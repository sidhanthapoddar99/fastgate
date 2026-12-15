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

/// The kinds of target that can export macros to another package's doctests.
const LIBRARIES: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

/// The files outside the packages that the doctests of `local`, each package with its folder,
/// read; or why they cannot all be listed. When any of them runs doctests, every library among
/// them is read, because a macro one exports can make docs in another.
pub(crate) fn scan(local: &[(&Package, PathBuf)]) -> Result<BTreeSet<PathBuf>, String> {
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
        return Ok(files);
    }
    let library = |kind: &String| LIBRARIES.contains(&kind.as_str());
    for (package, folder, target) in targets().filter(|(_, _, it)| it.kind.iter().any(library)) {
        let place = |why: String| format!("the docs of `{}`: {why}", package.name);
        let top = top(package, folder, &target.src_path).map_err(place)?;
        read(folder, &top, &mut files).map_err(place)?;
    }
    Ok(files)
}

/// The folder of the library's source at `source`, inside the package's folder `folder`, which
/// is resolved. An error for a source outside the package, or one reached through a link, because
/// rustc places its modules beside the path it is given, where the link's target shows nothing.
fn top(package: &Package, folder: &Path, source: &Path) -> Result<PathBuf, String> {
    let (manifest, source) = (lexical(&package.manifest_path), lexical(source));
    let inside = manifest
        .parent()
        .and_then(|at| source.strip_prefix(at).ok());
    let inside = inside.ok_or_else(|| "its library lies outside its package".to_owned())?;
    let source = folder.join(inside);
    let real = fastgate_base::path::canonical(&source)
        .map_err(|why| format!("{} ({why})", source.display()))?;
    if real != source {
        return Err(format!("{} is reached through a link", source.display()));
    }
    let top = source.parent().ok_or("its library has no folder")?;
    Ok(top.to_owned())
}

/// Adds what the docs of the library whose sources lie in `top` read outside `folder` to `files`.
fn read(folder: &Path, top: &Path, files: &mut BTreeSet<PathBuf>) -> Result<(), String> {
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
