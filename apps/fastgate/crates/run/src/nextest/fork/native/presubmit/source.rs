//! Locate Rust test functions in the checked-out module tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use syn::{Attribute, Expr, Item, ItemMod, Lit, Meta, ext::IdentExt as _};

const MAX_SOURCE: usize = 8 * 1024 * 1024;

pub(super) struct Sources<'a> {
    package: &'a Path,
    parsed: BTreeMap<PathBuf, Option<Rc<syn::File>>>,
}

impl<'a> Sources<'a> {
    pub(super) fn new(package: &'a Path) -> Self {
        Self {
            package,
            parsed: BTreeMap::new(),
        }
    }

    pub(super) fn locate(&mut self, entry: &Path, case: &str) -> Option<PathBuf> {
        let parts = case.split("::").collect::<Vec<_>>();
        self.in_file(entry.to_owned(), entry.parent()?.to_owned(), &parts)
    }

    fn in_file(&mut self, path: PathBuf, child_dir: PathBuf, parts: &[&str]) -> Option<PathBuf> {
        let file = self
            .parsed
            .entry(path.clone())
            .or_insert_with(|| parse(self.package, &path))
            .clone()?;
        if !known_attributes(&file.attrs) {
            return None;
        }
        let location = Location {
            attr_dir: path.parent()?.to_owned(),
            path,
            child_dir,
        };
        self.in_module(&location, &file.items, parts)
    }

    fn in_module(
        &mut self,
        location: &Location,
        items: &[Item],
        parts: &[&str],
    ) -> Option<PathBuf> {
        let (&name, rest) = parts.split_first()?;
        if rest.is_empty() {
            let mut matching = items.iter().filter_map(|item| match item {
                Item::Fn(function) if function.sig.ident.unraw() == name => {
                    Some(&function.attrs[..])
                }
                _ => None,
            });
            let attrs = matching.next()?;
            return (matching.next().is_none()
                && known_attributes(attrs)
                && attrs.iter().any(|attr| attr.path().is_ident("test")))
            .then(|| location.path.clone());
        }
        let mut matching = items.iter().filter_map(|item| match item {
            Item::Mod(module) if module.ident.unraw() == name => Some(module),
            _ => None,
        });
        let module = matching.next()?;
        if matching.next().is_some() || !known_attributes(&module.attrs) {
            return None;
        }
        self.in_child(location, module, name, rest)
    }

    fn in_child(
        &mut self,
        location: &Location,
        module: &ItemMod,
        name: &str,
        parts: &[&str],
    ) -> Option<PathBuf> {
        let explicit = explicit_path(&module.attrs, &location.attr_dir)?;
        if let Some((_, items)) = &module.content {
            let dir = explicit.unwrap_or_else(|| location.child_dir.join(name));
            let inline = Location {
                path: location.path.clone(),
                child_dir: dir.clone(),
                attr_dir: dir,
            };
            return self.in_module(&inline, items, parts);
        }
        if let Some(path) = explicit {
            return self.in_file(path.clone(), path.parent()?.to_owned(), parts);
        }
        let dir = location.child_dir.join(name);
        let flat = dir.with_extension("rs");
        let nested = dir.join("mod.rs");
        let path = match (flat.is_file(), nested.is_file()) {
            (true, false) => flat,
            (false, true) => nested,
            _ => return None,
        };
        self.in_file(path, dir, parts)
    }
}

struct Location {
    path: PathBuf,
    child_dir: PathBuf,
    attr_dir: PathBuf,
}

fn parse(package: &Path, path: &Path) -> Option<Rc<syn::File>> {
    if !path.starts_with(package)
        || path.extension()? != "rs"
        || fastgate_observe::forbidden(path)
        || path.canonicalize().ok()? != path
    {
        return None;
    }
    let bytes = fastgate_home::regular::read(path, MAX_SOURCE).ok()??;
    syn::parse_file(std::str::from_utf8(&bytes).ok()?)
        .ok()
        .map(Rc::new)
}

// Unknown conditions and attribute macros can replace a declaration with an item from another file.
fn known_attributes(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|attr| {
        if attr.path().is_ident("cfg") {
            return attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|ident| ident == "test");
        }
        [
            "allow",
            "deny",
            "deprecated",
            "doc",
            "expect",
            "forbid",
            "ignore",
            "no_implicit_prelude",
            "path",
            "should_panic",
            "test",
            "warn",
        ]
        .iter()
        .any(|name| attr.path().is_ident(name))
    })
}

fn explicit_path(attrs: &[Attribute], dir: &Path) -> Option<Option<PathBuf>> {
    let Some(attr) = attrs.iter().find(|attr| attr.path().is_ident("path")) else {
        return Some(None);
    };
    let Meta::NameValue(value) = &attr.meta else {
        return None;
    };
    let Expr::Lit(literal) = &value.value else {
        return None;
    };
    let Lit::Str(path) = &literal.lit else {
        return None;
    };
    let path = dir.join(path.value());
    (!fastgate_observe::forbidden(&path)).then_some(Some(path))
}
