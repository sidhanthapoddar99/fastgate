//! Rustdoc does not supply a dependency file for examples. Collect every
//! input the source or its Markdown examples can name. An unreadable block
//! warns the checkout while the remaining inputs still protect the pass.

use crate::metadata::graph::Package;
use fastgate_reuse::rust::docs::{self, Base, Macro};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Why the table narrows nothing for a target that runs doctests.
pub(crate) const UNLISTED: &str = "rustdoc records no file that a doctest reads";

/// The kinds of target that can export macros to another package's doctests.
const LIBRARIES: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

#[derive(Default)]
pub(super) struct Scan {
    pub(super) files: BTreeSet<PathBuf>,
    pub(super) warning: Option<String>,
}

impl Scan {
    fn warn(&mut self, path: &Path, line: usize, why: &str) {
        self.warning.get_or_insert_with(|| format!(
            "Rust doctest input at `{}:{line}` {why}. A saved pass may miss changes to other files it reads. Declare those inputs or use `--no-cache`.",
            path.display()
        ));
    }
}

/// All local libraries can export macros to examples of the tested packages.
pub(super) fn scan(local: &[(&Package, PathBuf)]) -> Scan {
    let mut result = Scan::default();
    if !local
        .iter()
        .any(|(package, _)| package.targets.iter().any(|t| t.doctest))
    {
        return result;
    }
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
            if let Some(top) = root.parent() {
                result.library(folder, top);
            } else {
                result.warn(&root, 1, "has no source folder");
            }
        }
    }
    result
}

impl Scan {
    fn library(&mut self, folder: &Path, top: &Path) {
        let mut sources = BTreeSet::new();
        self.walk(top, &mut sources);
        for file in sources {
            match read(&file) {
                Err(why) => self.warn(&file, 1, why),
                Ok(text) if docs::mentions(&text) => {
                    if let Some(named) = docs::named(&text) {
                        self.named(folder, top, &file, named);
                    } else {
                        self.warn(&file, line_of(&text, "include"), "could not be lexed");
                    }
                }
                Ok(_) => {}
            }
        }
    }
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

impl Scan {
    fn walk(&mut self, at: &Path, sources: &mut BTreeSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(at) else {
            return self.warn(at, 1, "cannot be read");
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.warn(at, 1, "contains an unreadable entry");
                continue;
            };
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                self.warn(&path, 1, "cannot be inspected");
                continue;
            };
            if kind.is_symlink() {
                self.warn(&path, 1, "is a link");
            } else if kind.is_dir() {
                if entry.file_name() == ".git"
                    || path.join("CACHEDIR.TAG").exists()
                    || path.join("Cargo.toml").exists()
                {
                    self.warn(&path, 1, "is a Git, build or package folder");
                } else {
                    self.walk(&path, sources);
                }
            } else if kind.is_file() && path.extension().is_some_and(|it| it == "rs") {
                sources.insert(path);
            }
        }
    }

    fn named(&mut self, folder: &Path, top: &Path, source: &Path, named: docs::Named) {
        let base = source.parent().unwrap_or(top);
        let line = named.line.unwrap_or(1);
        if let Some(why) = named.unsure {
            self.warn(source, line, why);
        }
        for module in named.modules {
            let path = lexical(&base.join(module));
            self.code(top, source, &path, line);
        }
        for (kind, from, path) in named.files {
            let start = match from {
                Base::Source => base,
                Base::Package => folder,
            };
            let path = lexical(&start.join(path));
            if kind == Macro::Code {
                self.code(top, source, &path, line);
            }
            if let Some(file) = self.add(&path)
                && kind == Macro::Text
            {
                self.markdown(folder, base, &file);
            }
        }
    }

    fn code(&mut self, top: &Path, source: &Path, path: &Path, line: usize) {
        if !path.starts_with(top) || !path.extension().is_some_and(|it| it == "rs") {
            self.add(path);
            self.warn(source, line, "names code outside the scanned sources");
        }
    }

    fn add(&mut self, path: &Path) -> Option<PathBuf> {
        let real = fastgate_base::path::canonical(path).ok()?;
        if fastgate_base::forbidden(path) || fastgate_base::forbidden(&real) || !real.is_file() {
            self.warn(path, 1, "cannot be inspected as a regular input");
            return None;
        }
        self.files.insert(real.clone());
        Some(real)
    }

    fn markdown(&mut self, folder: &Path, base: &Path, file: &Path) {
        let text = match read(file) {
            Ok(text) => text,
            Err(why) => return self.warn(file, 1, why),
        };
        let named = docs::document(&text);
        if let Some(why) = named.unsure {
            self.warn(file, named.line.unwrap_or(1), why);
        }
        for (_, from, path) in named.files {
            match from {
                Base::Package => {
                    self.add(&lexical(&folder.join(path)));
                }
                Base::Source => {
                    // A doctest can be placed at the including source or the
                    // document. Count either existing spelling.
                    self.add(&lexical(&base.join(&path)));
                    if let Some(dir) = file.parent() {
                        self.add(&lexical(&dir.join(path)));
                    }
                }
            }
        }
    }
}

fn line_of(text: &str, word: &str) -> usize {
    text.lines()
        .position(|s| s.contains(word))
        .map_or(1, |i| i + 1)
}

fn read(source: &Path) -> Result<String, &'static str> {
    if fastgate_base::forbidden(source) {
        return Err("is a credential file, which fastgate never opens");
    }
    let real = fastgate_base::path::canonical(source).map_err(|_| "cannot be resolved")?;
    if fastgate_base::forbidden(&real) {
        return Err("is a credential file, which fastgate never opens");
    }
    std::fs::read_to_string(real).map_err(|_| "cannot be read")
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
