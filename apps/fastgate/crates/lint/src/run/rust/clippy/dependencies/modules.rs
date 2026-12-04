//! The files one crate compiles as Rust modules, found from its root the way rustc finds them.
//!
//! Dep-info names every file rustc read, including text and data pulled in by `include_str!` or
//! `include_bytes!`. Only a file this walk reaches through `mod` declarations earns credit. A file
//! the walk cannot place, behind a macro, a block, an unknown attribute or a parse error, earns
//! none, and neither do the modules below it.

use super::attributes::{self, Facts};
use crate::finding::lexical;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

const MAX_SOURCE: usize = 8 * 1024 * 1024;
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

/// The checkout-relative `.rs` files that `crate_root` compiles as modules. `loaded` holds the
/// lexical paths from the artifact's dep-info.
pub(super) fn checked(
    root: &Path,
    crate_root: &Path,
    loaded: &BTreeSet<PathBuf>,
    facts: &Facts<'_>,
) -> BTreeSet<PathBuf> {
    let mut parser = Parser::new();
    let (Ok(()), Some(dir), Ok(real_root)) = (
        parser.set_language(&tree_sitter_rust::LANGUAGE.into()),
        crate_root.parent(),
        root.canonicalize(),
    ) else {
        return BTreeSet::new();
    };
    let mut walk = Walk {
        root,
        real_root,
        loaded,
        facts,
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
            walk.file(&mut parser, &file, &scope);
        }
    }
    walk.credited
}

struct Walk<'a> {
    root: &'a Path,
    real_root: PathBuf,
    loaded: &'a BTreeSet<PathBuf>,
    facts: &'a Facts<'a>,
    pending: Vec<(PathBuf, Scope)>,
    credited: BTreeSet<PathBuf>,
}

impl Walk<'_> {
    /// Reads a module file by the path rustc used, then credits it and queues its children.
    fn file(&mut self, parser: &mut Parser, file: &Path, scope: &Scope) {
        if !self.loaded.contains(&lexical(file)) || fastgate_process::forbidden(file) {
            return;
        }
        let Ok(Some(text)) = fastgate_home::regular::read(file, MAX_SOURCE) else {
            return;
        };
        let Some(tree) = parser.parse(&text, None) else {
            return;
        };
        let body = tree.root_node();
        if body.has_error() || !attributes::compiles(body, &text, self.facts) {
            return;
        }
        if let Some(local) = self.local(file) {
            self.credited.insert(local);
        }
        self.items(body, &text, scope);
    }

    /// The checkout-relative name of a Rust file, when that name reaches the file rustc read.
    fn local(&self, file: &Path) -> Option<PathBuf> {
        let named = lexical(file);
        let local = named.strip_prefix(self.root).ok()?;
        let real = file.canonicalize().ok()?;
        let same = named.canonicalize().ok()? == real
            && real.starts_with(&self.real_root)
            && !fastgate_process::forbidden(&real);
        (same && local.extension()? == "rs").then(|| local.to_owned())
    }

    /// Follows the module declarations directly in `body`, a file or an inline module.
    fn items(&mut self, body: Node<'_>, text: &[u8], scope: &Scope) {
        let mut cursor = body.walk();
        let mut outer = Vec::new();
        for item in body.named_children(&mut cursor) {
            match item.kind() {
                "attribute_item" => {
                    outer.push(item);
                    continue;
                }
                "line_comment" | "block_comment" | "inner_attribute_item" => continue,
                "mod_item" => self.module(item, &outer, text, scope),
                _ => {}
            }
            outer.clear();
        }
    }

    fn module(&mut self, item: Node<'_>, outer: &[Node<'_>], text: &[u8], scope: &Scope) {
        let Some(path) = attributes::loads(outer, text, self.facts) else {
            return;
        };
        let Some(name) = item
            .child_by_field_name("name")
            .and_then(|name| name.utf8_text(text).ok())
        else {
            return;
        };
        let name = name.strip_prefix("r#").unwrap_or(name);
        if let Some(body) = item.child_by_field_name("body") {
            // An inline module's `#[path]` names a folder beside the declaring file.
            let dir = match path {
                Some(path) => scope.dir.join(path),
                None => scope.children().join(name),
            };
            if attributes::compiles(body, text, self.facts) {
                self.items(body, text, &Scope::owned(dir));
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
            None => self.default_file(scope, name),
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
