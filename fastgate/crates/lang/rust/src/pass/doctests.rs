//! The files a Rust target's doctests may read by a path in their sources, so that one Git ignores
//! counts too. rustdoc builds the crate and each example as programs of their own and records no
//! file they read, so a target that runs doctests leaves the reads table nothing to narrow by, and
//! its key counts every tracked file by content. Git-ignored files count only in the packages and
//! where fastgate is told, and not even there when fastgate takes them for logs, so the files below
//! join the key as they are: each path that `include!`, `include_str!` or `include_bytes!` names in
//! a local library's sources, as `#[doc = include_str!("../README.md")]` does. The scan reads every
//! Rust source in the folder of each library's root. Where it cannot be sure that it saw every such
//! path, it says why, and the target keeps no pass: a folder or a link there it does not read, a
//! module or an `include!` file outside what it reads, a path that a macro makes, a macro called
//! through a macro's argument, which can be a file macro, and a file macro in doc text, which is
//! the code of the doctests. A fixed file below `OUT_DIR` counts as the build script that writes it
//! says. A source with a credential's name is an error before anything reads it.

use crate::metadata::graph::Package;
use fastgate_reuse::rust::docs::{self, Base, Macro};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Why the table narrows nothing for a target that runs doctests.
pub(crate) const UNLISTED: &str = "rustdoc records no file that a doctest reads";

/// The kinds of target that can export macros to another package's doctests.
const LIBRARIES: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

/// The files that the libraries of `local`, each package with its folder, name for rustdoc, when
/// any of them runs doctests. Every library among them is read, because
/// a macro one exports can bring a file into another's docs. An error says why the scan cannot be
/// sure that it found every one.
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
        let root = source(package, folder, &target.src_path);
        let top = root
            .parent()
            .ok_or_else(|| unsure(&root, "has no folder"))?;
        let mut sources = BTreeSet::new();
        walk(top, &mut sources)?;
        for source in &sources {
            let text = read(source)?;
            named((folder, top), (source, &text), &mut files)?;
        }
    }
    Ok(files)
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

/// Every Rust source below `at`. A Git folder, a build folder, which Cargo marks with
/// `CACHEDIR.TAG`, the folder of another package, a link and a folder that cannot be read are
/// errors, because a module there would go unread.
fn walk(at: &Path, sources: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(at).map_err(|_| unsure(at, "cannot be read"))?;
    for entry in entries {
        let entry = entry.map_err(|_| unsure(at, "cannot be read"))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|_| unsure(&path, "cannot be read"))?;
        if kind.is_symlink() {
            return Err(unsure(&path, "is a link"));
        }
        if kind.is_dir() {
            let skipped = entry.file_name() == ".git"
                || path.join("CACHEDIR.TAG").exists()
                || path.join("Cargo.toml").exists();
            if skipped {
                return Err(unsure(&path, "is a Git, build or package folder"));
            }
            walk(&path, sources)?;
        } else if kind.is_file() && path.extension().is_some_and(|it| it == "rs") {
            sources.insert(path);
        }
    }
    Ok(())
}

/// Adds each file that `source` names to `files`, where it really lies, also in the package's
/// `folder`, where Git may ignore it. A file that is not there adds nothing, because the build
/// fails without it. A module or an `include!` file that the walk of `top` did not read, a path
/// the scan cannot work out, and a file macro in doc text, are errors.
fn named(
    (folder, top): (&Path, &Path),
    (source, text): (&Path, &str),
    files: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    if !docs::mentions(text) {
        return Ok(());
    }
    let named = docs::named(text).ok_or_else(|| unsure(source, "is not Rust that lexes"))?;
    if let Some(why) = named.unsure {
        return Err(unsure(source, why));
    }
    let base = source.parent().unwrap_or(top);
    let read = |path: &Path| path.starts_with(top) && path.extension().is_some_and(|it| it == "rs");
    for module in &named.modules {
        if !read(&lexical(&base.join(module))) {
            return Err(unsure(
                source,
                "places a module outside the sources the scan reads",
            ));
        }
    }
    for (kind, from, path) in &named.files {
        let begins = match from {
            Base::Source => base,
            Base::Package => folder,
        };
        let at = lexical(&begins.join(path));
        if *kind == Macro::Code && !read(&at) {
            return Err(unsure(
                source,
                "includes code outside the sources the scan reads",
            ));
        }
        let Ok(real) = fastgate_base::path::canonical(&at) else {
            continue;
        };
        if *kind == Macro::Text && real.is_file() && !plain(&real) {
            return Err(unsure(
                &real,
                "is text with a file macro, which can be doc text",
            ));
        }
        if real.is_file() && !fastgate_base::forbidden(&real) {
            files.insert(real);
        }
    }
    Ok(())
}

/// The text of the source at `source`. A credential file, by the name it is spelled with or the
/// one it resolves to, is an error before anything reads it.
fn read(source: &Path) -> Result<String, String> {
    let credential = || unsure(source, "is a credential file, which fastgate never opens");
    if fastgate_base::forbidden(source) {
        return Err(credential());
    }
    let real = fastgate_base::path::canonical(source);
    let real = real.map_err(|_| unsure(source, "cannot be read"))?;
    if fastgate_base::forbidden(&real) {
        return Err(credential());
    }
    std::fs::read_to_string(&real).map_err(|_| unsure(source, "cannot be read"))
}

/// Whether the text at `path` names no file macro, which a doctest in it could run.
fn plain(path: &Path) -> bool {
    let text = (!fastgate_base::forbidden(path)).then(|| std::fs::read_to_string(path).ok());
    text.flatten()
        .is_some_and(|text| !docs::document_names_a_file_macro(&text))
}

/// Why the scan cannot be sure, of `path`.
pub(crate) fn unsure(path: &Path, why: &str) -> String {
    format!(
        "the doctests may read a file that no scan names: `{}` {why}",
        path.display()
    )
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
