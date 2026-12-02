use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use syn::{Attribute, Expr, Item, Lit, Meta};

pub(super) type Check<T> = Result<T, String>;

pub(super) fn read(path: &Path) -> Check<String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn walk_harness(
    root: &Path,
    entry: &Path,
    sources: &BTreeSet<PathBuf>,
    reached: &mut BTreeSet<PathBuf>,
) -> Check<()> {
    let entry = normalize(entry);
    if !sources.contains(&entry) {
        return Err(format!(
            "{}: expected the integration harness under tests/",
            root.join(entry).display()
        ));
    }
    let mut walk = Walk {
        root,
        sources,
        reached,
        seen: BTreeSet::new(),
    };
    walk.file(&entry, entry.parent().expect("entry under tests/"))
}

struct Walk<'a> {
    root: &'a Path,
    sources: &'a BTreeSet<PathBuf>,
    reached: &'a mut BTreeSet<PathBuf>,
    seen: BTreeSet<(PathBuf, PathBuf)>,
}

impl Walk<'_> {
    fn file(&mut self, source: &Path, module_dir: &Path) -> Check<()> {
        if !self.sources.contains(source) || !self.seen.insert((source.into(), module_dir.into())) {
            return Ok(());
        }
        self.reached.insert(source.to_owned());
        let full = self.root.join(source);
        let syntax = syn::parse_file(&read(&full)?)
            .map_err(|error| format!("{}: {error}", full.display()))?;
        if unconditional(&syntax.attrs) {
            self.items(
                &syntax.items,
                source.parent().expect("source under tests/"),
                module_dir,
            )?;
        }
        Ok(())
    }

    fn items(&mut self, items: &[Item], path_dir: &Path, module_dir: &Path) -> Check<()> {
        for item in items {
            let Item::Mod(module) = item else { continue };
            if !unconditional(&module.attrs) {
                continue;
            }
            let name = module.ident.to_string();
            let plain_dir = module_dir.join(name.trim_start_matches("r#"));
            let override_path =
                module_path(&module.attrs).map(|path| normalize(&path_dir.join(path)));
            if let Some((_, items)) = &module.content {
                let nested_dir = override_path.as_deref().unwrap_or(&plain_dir);
                self.items(items, nested_dir, nested_dir)?;
            } else if let Some(source) = override_path {
                // A literal #[path] module uses its physical directory for its own children.
                self.file(&source, source.parent().unwrap_or(Path::new("")))?;
            } else {
                let sibling = plain_dir.with_extension("rs");
                let index = plain_dir.join("mod.rs");
                if self.sources.contains(&sibling) && self.sources.contains(&index) {
                    return Err(format!(
                        "{} and {} both define the same module",
                        self.root.join(sibling).display(),
                        self.root.join(index).display()
                    ));
                }
                self.file(&sibling, &plain_dir)?;
                self.file(&index, &plain_dir)?;
            }
        }
        Ok(())
    }
}

// Conditional declarations and attribute macros can leave a file out of the test build.
fn unconditional(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|attr| {
        [
            "allow",
            "deny",
            "deprecated",
            "doc",
            "expect",
            "forbid",
            "no_implicit_prelude",
            "path",
            "warn",
        ]
        .into_iter()
        .any(|name| attr.path().is_ident(name))
    })
}

fn module_path(attrs: &[Attribute]) -> Option<PathBuf> {
    let attribute = attrs.iter().find(|attr| attr.path().is_ident("path"))?;
    let Meta::NameValue(pair) = &attribute.meta else {
        return None;
    };
    let Expr::Lit(expr) = &pair.value else {
        return None;
    };
    match &expr.lit {
        Lit::Str(path) => Some(PathBuf::from(path.value())),
        _ => None,
    }
}

// Resolve literal #[path] components lexically. Only paths found by the tests/ walk are read.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if normalized.ends_with("..") || !normalized.pop() {
                    normalized.push("..");
                }
            }
            Component::CurDir => {}
            _ => normalized.push(component),
        }
    }
    normalized
}
