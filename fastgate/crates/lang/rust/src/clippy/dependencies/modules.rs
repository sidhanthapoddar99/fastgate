//! The files one crate compiles as Rust modules, found from its root the way rustc finds them.
//!
//! Dep-info names every file rustc read, including text and data pulled in by `include_str!` or
//! `include_bytes!`. Only a file this walk reaches through `mod` declarations earns credit. A file
//! the walk cannot place, behind a macro, a block or an unknown attribute, earns none, and neither do
//! the modules below it. The same goes for a file that does not split into Rust's tokens.

pub(super) mod outline;

use super::attributes::{self, Facts};
use fastgate_diag::findings::finding::lexical;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use syn::{Item, ItemMod, ext::IdentExt};

const MAX_FILES: usize = 100_000;

/// Where `mod name;` looks inside one module, as rustc's module directory and its pending name.
/// A non-`mod.rs` file `a.rs` keeps `a` pending, so its children live in `a/`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Scope {
    dir: PathBuf,
    pending: Option<String>,
}

impl Scope {
    fn owned(dir: PathBuf) -> Self {
        Self { dir, pending: None }
    }

    fn children(&self) -> PathBuf {
        match &self.pending {
            Some(name) => self.dir.join(name),
            None => self.dir.clone(),
        }
    }
}

/// The outlines of the module files of one dep-info read, by the path the walk opened, so artifacts
/// that share sources, such as a library and its test build, read each file once. A file that could
/// not be read is kept as `None`. Each artifact still applies its own dep-info, attributes and links
/// to the outline.
#[derive(Default)]
pub(super) struct Sources {
    outlines: BTreeMap<PathBuf, Option<Rc<syn::File>>>,
}

impl Sources {
    /// Reads `files` ahead of the walks on up to `threads` threads. A walk reads one that is missing
    /// here by itself.
    pub(super) fn ahead(files: &[&Path], threads: usize) -> Self {
        let read = fastgate_base::parallel::ordered(files, threads, |file| outline::read(file));
        let outlines = files.iter().zip(read).map(|(file, text)| {
            let outline = text.flatten().and_then(|text| outline::parse(&text));
            (file.to_path_buf(), outline.map(Rc::new))
        });
        Self {
            outlines: outlines.collect(),
        }
    }

    fn outline(&mut self, file: &Path) -> Option<Rc<syn::File>> {
        self.outlines
            .entry(file.to_owned())
            .or_insert_with(|| outline::parse(&outline::read(file)?).map(Rc::new))
            .clone()
    }
}

/// The checkout-relative `.rs` files that `crate_root` compiles as modules. `loaded` holds the
/// lexical paths from the artifact's dep-info.
pub(super) fn checked(
    root: &Path,
    crate_root: &Path,
    loaded: &BTreeSet<PathBuf>,
    facts: &Facts<'_>,
    sources: &mut Sources,
) -> BTreeSet<PathBuf> {
    let (Some(dir), Ok(real_root)) = (crate_root.parent(), fastgate_base::path::canonical(root))
    else {
        return BTreeSet::new();
    };
    let mut walk = Walk {
        root,
        real_root,
        loaded,
        facts,
        sources,
        pending: vec![(crate_root.to_owned(), Scope::owned(dir.to_owned()))],
        credited: BTreeSet::new(),
    };
    let mut seen = BTreeSet::new();
    while let Some((file, scope)) = walk.pending.pop() {
        if seen.len() >= MAX_FILES {
            break;
        }
        let key = (lexical(&file), lexical(&scope.dir), scope.pending.clone());
        if seen.insert(key) {
            walk.file(&file, &scope);
        }
    }
    walk.credited
}

struct Walk<'a> {
    root: &'a Path,
    real_root: PathBuf,
    loaded: &'a BTreeSet<PathBuf>,
    facts: &'a Facts<'a>,
    sources: &'a mut Sources,
    pending: Vec<(PathBuf, Scope)>,
    credited: BTreeSet<PathBuf>,
}

impl Walk<'_> {
    /// Reads a module file by the path rustc used, then credits it and queues its children.
    fn file(&mut self, file: &Path, scope: &Scope) {
        if !self.loaded.contains(&lexical(file)) || fastgate_base::forbidden(file) {
            return;
        }
        let Some(body) = self.sources.outline(file) else {
            return;
        };
        if !attributes::compiles(&body.attrs, self.facts) {
            return;
        }
        if let Some(local) = self.local(file) {
            self.credited.insert(local);
        }
        self.items(&body.items, scope);
    }

    /// The checkout-relative name of a Rust file, when that name reaches the file rustc read.
    fn local(&self, file: &Path) -> Option<PathBuf> {
        let named = lexical(file);
        let local = named.strip_prefix(self.root).ok()?;
        let real = fastgate_base::path::canonical(file).ok()?;
        let same = (named == file || fastgate_base::path::canonical(&named).ok()? == real)
            && real.starts_with(&self.real_root)
            && !fastgate_base::forbidden(&real);
        (same && local.extension()? == "rs").then(|| local.to_owned())
    }

    /// Follows the module declarations directly in `body`, a file or an inline module.
    fn items(&mut self, items: &[Item], scope: &Scope) {
        for item in items {
            if let Item::Mod(module) = item {
                self.module(module, scope);
            }
        }
    }

    fn module(&mut self, item: &ItemMod, scope: &Scope) {
        let Some(path) = attributes::loads(&item.attrs, self.facts) else {
            return;
        };
        let name = item.ident.unraw().to_string();
        if let Some((_, body)) = &item.content {
            // An inline module's `#[path]` names a folder beside the declaring file.
            let dir = match path {
                Some(path) => scope.dir.join(path),
                None => scope.children().join(name),
            };
            if attributes::compiles(&item.attrs, self.facts) {
                self.items(body, &Scope::owned(dir));
            }
            return;
        }
        let next = match path {
            // rustc treats every `#[path]` file as a `mod.rs`: its children are its siblings.
            Some(path) => {
                let file = scope.dir.join(path);
                file.parent()
                    .map(|dir| (file.clone(), Scope::owned(dir.to_owned())))
            }
            None => self.default_file(scope, &name),
        };
        self.pending.extend(next);
    }

    /// `name.rs` or `name/mod.rs`, whichever one rustc read.
    fn default_file(&self, scope: &Scope, name: &str) -> Option<(PathBuf, Scope)> {
        let base = scope.children();
        let flat = base.join(format!("{name}.rs"));
        let nested = base.join(name).join("mod.rs");
        match (
            self.loaded.contains(&lexical(&flat)),
            self.loaded.contains(&lexical(&nested)),
        ) {
            (true, false) => Some((
                flat,
                Scope {
                    dir: base,
                    pending: Some(name.to_owned()),
                },
            )),
            (false, true) => Some((nested, Scope::owned(base.join(name)))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
