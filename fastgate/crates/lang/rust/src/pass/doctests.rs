//! Rustdoc does not supply a dependency file for examples. Collect every input the sources or
//! their Markdown examples can name, reading as source each file rustc reads as one: every Rust
//! file below the library's folder, links included, and each file that a `#[path]` module or
//! `include!` names, to any depth. Rustc names a file by the path it opened, so a relative path in
//! it begins in that path's folder: the link's folder for a linked file, the included file's folder
//! for an included one. An unreadable block warns the checkout while the remaining inputs still
//! protect the pass.

mod follow;
mod reading;

use crate::metadata::graph::Package;
use fastgate_base::ignored::CACHE_TAG;
use fastgate_base::path::lexical;
use fastgate_run::language::Listed;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The kinds of target that can export macros to another package's doctests.
const LIBRARIES: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

#[derive(Default)]
pub(super) struct Scan {
    pub(super) files: BTreeSet<PathBuf>,
    pub(super) warning: Option<String>,
    /// Whether a doc macro may read a file that no path names, so rustdoc may read any file.
    pub(super) unnamed: bool,
}

/// A file that rustc reads as source: its path as rustc names it, the real file, and the real
/// folder that its relative paths begin in.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Source {
    named: PathBuf,
    real: PathBuf,
    base: PathBuf,
}

impl Source {
    /// The source that rustc names `named`, whose real path is `real`, `None` when its folder
    /// cannot be resolved.
    fn at(named: PathBuf, real: PathBuf) -> Option<Self> {
        let base = fastgate_base::path::canonical(named.parent()?).ok()?;
        Some(Self { named, real, base })
    }
}

/// One scan as it goes. A real folder is walked once and a real file is read once from each real
/// folder that names it, so a link that loops ends and no file is read twice alike.
struct Scanner<'c> {
    scan: Scan,
    /// The checkout's real top folder. The scan reads no source outside it.
    checkout: &'c Path,
    listed: Option<&'c Listed<'c>>,
    folders: BTreeSet<PathBuf>,
    sources: BTreeSet<(PathBuf, PathBuf)>,
    /// What the sources of the libraries say, read together before each is followed in its turn.
    ahead: BTreeMap<(PathBuf, PathBuf), reading::Read>,
}

#[cfg(test)]
fn scan(local: &[(&Package, PathBuf)], checkout: &Path) -> Scan {
    scan_listed(local, checkout, None)
}

/// All local libraries can export macros to examples of the tested packages. `checkout` is the
/// real top folder of the checkout.
pub(super) fn scan_listed(
    local: &[(&Package, PathBuf)],
    checkout: &Path,
    listed: Option<&Listed<'_>>,
) -> Scan {
    let mut scanner = Scanner::new(checkout);
    scanner.listed = listed;
    if !local
        .iter()
        .any(|(package, _)| package.targets.iter().any(|t| t.doctest))
    {
        return scanner.scan;
    }
    let mut libraries = Vec::new();
    for (package, folder) in local {
        for target in &package.targets {
            if !target
                .kind
                .iter()
                .any(|kind| LIBRARIES.contains(&kind.as_str()))
            {
                continue;
            }
            let root = source(package, folder, &target.src_path);
            match root.parent() {
                Some(top) => libraries.push((folder, scanner.library(top))),
                None => scanner.warn(&root, 1, "has no source folder"),
            }
        }
    }
    scanner.read(libraries);
    scanner.scan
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

impl<'c> Scanner<'c> {
    fn new(checkout: &'c Path) -> Self {
        Self {
            scan: Scan::default(),
            checkout,
            listed: None,
            folders: BTreeSet::new(),
            sources: BTreeSet::new(),
            ahead: BTreeMap::new(),
        }
    }

    /// Reads the sources of each library, whose package's folder is beside them.
    fn read(&mut self, libraries: Vec<(&PathBuf, BTreeSet<Source>)>) {
        let sources = libraries.iter().flat_map(|(_, sources)| sources);
        self.ahead = reading::ahead(sources, self.checkout);
        for (folder, sources) in libraries {
            for source in sources {
                self.source(folder, source);
            }
        }
    }

    /// The sources below `top`, a library's source folder, that no library before it has.
    fn library(&mut self, top: &Path) -> BTreeSet<Source> {
        let mut sources = BTreeSet::new();
        match fastgate_base::path::canonical(top) {
            Ok(real) if self.folders.insert(real.clone()) => self.walk(top, &real, &mut sources),
            Ok(_) => {}
            Err(_) => self.warn(top, 1, "cannot be read"),
        }
        sources
    }

    /// Collects the Rust files below `at`, whose real folder is `real`. Rustc opens what a link
    /// leads to under the link's own name, so a linked file or folder counts as one in its place.
    fn walk(&mut self, at: &Path, real: &Path, sources: &mut BTreeSet<Source>) {
        let Ok(entries) = std::fs::read_dir(at) else {
            return self.warn(at, 1, "cannot be read");
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.warn(at, 1, "contains an unreadable entry");
                continue;
            };
            let path = entry.path();
            let kind = entry.file_type().and_then(|kind| match kind.is_symlink() {
                true => std::fs::metadata(&path).map(|meta| (meta.file_type(), true)),
                false => Ok((kind, false)),
            });
            let Ok((kind, link)) = kind else {
                self.warn(&path, 1, "cannot be inspected");
                continue;
            };
            let rust = kind.is_file() && path.extension().is_some_and(|it| it == "rs");
            if !kind.is_dir() && !rust {
                continue;
            }
            let Some(found) = located(&path, real, link) else {
                self.warn(&path, 1, "cannot be resolved");
                continue;
            };
            if kind.is_dir() {
                self.folder(&path, (found, link), entry.file_name() == ".git", sources);
            } else {
                sources.insert(Source {
                    named: path,
                    real: found,
                    base: real.to_owned(),
                });
            }
        }
    }

    /// Walks the folder `path`, whose real path is `real`, once. Only a link can lead out of the
    /// checkout, because a plain folder lies in the one that holds it.
    fn folder(
        &mut self,
        path: &Path,
        (real, link): (PathBuf, bool),
        git: bool,
        sources: &mut BTreeSet<Source>,
    ) {
        if git || path.join(CACHE_TAG).exists() || path.join("Cargo.toml").exists() {
            return self.warn(path, 1, "is a Git, build or package folder");
        }
        if link && !real.starts_with(self.checkout) {
            self.warn(path, 1, "leads outside the checkout");
        } else if self.folders.insert(real.clone()) {
            self.walk(path, &real, sources);
        }
    }

    fn warn(&mut self, path: &Path, line: usize, why: &str) {
        self.scan
            .warning
            .get_or_insert_with(|| message(path, line, why));
    }

    /// A doc macro at `path:line` may read a file that no path names, so the target counts every
    /// listed file in its boundary. Its warning is the one the checkout sees, because it says what
    /// makes the target rerun after any edit there.
    fn unnamed(&mut self, path: &Path, line: usize, why: &str) {
        if !std::mem::replace(&mut self.scan.unnamed, true) {
            self.scan.warning = Some(format!(
                "Rust doctest input at `{}:{line}` {why}, so the scan cannot tell which file it reads. The target counts every file Git lists in its boundary, docs included, and reruns after an edit to any of them. Call the file macro by its own name with a path the scan can read to end this.",
                lexical(path).display()
            ));
        }
    }
}

/// The real path of `path`, an entry of the folder whose real path is `real`. Only a link is asked
/// where it leads: a plain entry's real path is its folder's with its own name.
fn located(path: &Path, real: &Path, link: bool) -> Option<PathBuf> {
    match link {
        true => fastgate_base::path::canonical(path).ok(),
        false => Some(real.join(path.file_name()?)),
    }
}

fn message(path: &Path, line: usize, why: &str) -> String {
    format!(
        "Rust doctest input at `{}:{line}` {why}. A saved pass may miss changes to other files it reads. Declare those inputs or use `--no-cache`.",
        lexical(path).display()
    )
}

#[cfg(test)]
mod tests;
