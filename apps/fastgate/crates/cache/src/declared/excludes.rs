//! Prune Git-ignored folders before the owner walk enters them.

use super::{Request, refusal};
use crate::Unkeyable;
use fastgate_git::Repo;
use fastgate_observe::probe;
use fastgate_select::{Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Copy)]
enum Store {
    JavaScript,
    Python,
    Bower,
}

const DEFAULTS: &[(&str, Option<Store>)] = &[
    ("node_modules", Some(Store::JavaScript)),
    (".venv", Some(Store::Python)),
    ("venv", Some(Store::Python)),
    (".tox", Some(Store::Python)),
    (".nox", Some(Store::Python)),
    ("bower_components", Some(Store::Bower)),
    ("__pycache__", None),
    (".mypy_cache", None),
    (".ruff_cache", None),
    (".pytest_cache", None),
    (".turbo", None),
    (".parcel-cache", None),
    (".vite", None),
    (".gradle", None),
    (".cache", None),
    ("target", None),
    ("dist", None),
    ("build", None),
    ("out", None),
    (".next", None),
    (".nuxt", None),
    (".svelte-kit", None),
    ("coverage", None),
];

pub fn default_excludes() -> impl Iterator<Item = &'static str> {
    DEFAULTS.iter().map(|(name, _)| *name)
}

pub(super) struct Exclusions<'a> {
    root: &'a Path,
    repo: &'a Repo,
    visible: &'a [String],
    names: BTreeMap<&'a str, Option<Store>>,
    ignored: BTreeMap<PathBuf, bool>,
    lockfiles: BTreeSet<PathBuf>,
    stores: BTreeSet<PathBuf>,
    until: Instant,
}

impl<'a> Exclusions<'a> {
    pub(super) fn new(
        request: &Request<'a>,
        root: &'a Path,
        repo: &'a Repo,
        visible: &'a [String],
        until: Instant,
    ) -> Self {
        let mut names = BTreeMap::new();
        if request.default_excludes {
            names.extend(DEFAULTS.iter().copied());
        }
        for name in request.exclude {
            let store = DEFAULTS.iter().find(|(builtin, _)| builtin == name);
            names.insert(name, store.and_then(|(_, store)| *store));
        }
        Self {
            root,
            repo,
            visible,
            names,
            ignored: BTreeMap::new(),
            lockfiles: BTreeSet::new(),
            stores: BTreeSet::new(),
            until,
        }
    }

    pub(super) fn named(&self, pattern: &Pattern) -> NamedDirs {
        if self.names.is_empty() {
            return NamedDirs::None;
        }
        let mut prefixes = Vec::new();
        let mut end = 0;
        for part in pattern.glob.split('/') {
            end += part.len();
            let Some(names_directory) = self.names_directory(pattern, part) else {
                return NamedDirs::All;
            };
            if names_directory {
                prefixes.push(Pattern {
                    glob: pattern.glob[..end].into(),
                    source: pattern.source.clone(),
                });
            }
            end += 1;
        }
        if prefixes.is_empty() {
            return NamedDirs::None;
        }
        PatternSet::new(&prefixes, "explicit owner directory", &mut Vec::new())
            .map_or(NamedDirs::All, NamedDirs::Prefixes)
    }

    fn names_directory(&self, pattern: &Pattern, part: &str) -> Option<bool> {
        if !part.contains(['{', '}', '[', ']', '\\']) {
            return Some(self.names.contains_key(part));
        }
        // Brace alternatives may span a slash. Keep the full walk when splitting a component
        // would cut an alternative in half.
        let component = Pattern {
            glob: part.into(),
            source: pattern.source.clone(),
        };
        let set = PatternSet::new(&[component], "owner directory component", &mut Vec::new())?;
        Some(self.names.keys().any(|name| set.is_match(name)))
    }

    pub(super) fn skip(&mut self, path: &Path, named: &NamedDirs) -> Result<bool, Unkeyable> {
        let Some(text) = path.to_str() else {
            return Ok(false);
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Ok(false);
        };
        let Some(store) = self.names.get(name).copied() else {
            return Ok(false);
        };
        if named.includes(text) || !self.is_ignored(path, text)? {
            return Ok(false);
        }
        if let Some(store) = store
            && !self.stores.contains(path)
        {
            self.lockfiles
                .extend(nearest_locks(self.root, path, store, self.until)?);
            self.stores.insert(path.to_owned());
        }
        Ok(true)
    }

    fn is_ignored(&mut self, path: &Path, text: &str) -> Result<bool, Unkeyable> {
        if let Some(ignored) = self.ignored.get(path) {
            return Ok(*ignored);
        }
        let ignored = !self.has_visible_path(text)
            && self.repo.ignores(text).map_err(|_| {
                refusal(&format!("Git could not check whether `{text}` is ignored"))
            })?;
        self.ignored.insert(path.to_owned(), ignored);
        Ok(ignored)
    }

    fn has_visible_path(&self, text: &str) -> bool {
        let prefix = format!("{text}/");
        let first_child = self.visible.partition_point(|path| path < &prefix);
        self.visible
            .binary_search_by(|path| path.as_str().cmp(text))
            .is_ok()
            || self
                .visible
                .get(first_child)
                .is_some_and(|path| path.starts_with(&prefix))
    }

    pub(super) fn into_inputs(self) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
        (self.lockfiles, self.stores)
    }
}

pub(super) enum NamedDirs {
    None,
    Prefixes(PatternSet),
    All,
}

impl NamedDirs {
    fn includes(&self, path: &str) -> bool {
        match self {
            Self::None => false,
            Self::Prefixes(set) => set.is_match(path),
            Self::All => true,
        }
    }
}

fn nearest_locks(
    root: &Path,
    store: &Path,
    kind: Store,
    until: Instant,
) -> Result<Vec<PathBuf>, Unkeyable> {
    for parent in store.ancestors().skip(1) {
        let unreadable = |_| {
            refusal(&format!(
                "the lockfile for ignored dependency store `{}` could not be checked",
                store.display()
            ))
        };
        let paths = lockfiles(root, parent, kind, until).map_err(unreadable)?;
        if !paths.is_empty() {
            return Ok(paths);
        }
        if package_boundary(&root.join(parent), kind).map_err(unreadable)? {
            break;
        }
    }
    Err(refusal(&format!(
        "ignored dependency store `{}` has no covering lockfile",
        store.display()
    )))
}

fn package_boundary(dir: &Path, kind: Store) -> io::Result<bool> {
    let manifests: &[&str] = match kind {
        Store::JavaScript => &["package.json"],
        Store::Python => &["pyproject.toml", "setup.cfg", "setup.py", "Pipfile"],
        Store::Bower => &["bower.json"],
    };
    for name in manifests {
        match dir.join(name).symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn lockfiles(root: &Path, parent: &Path, kind: Store, until: Instant) -> io::Result<Vec<PathBuf>> {
    let names: &[&str] = match kind {
        Store::JavaScript => &[
            "bun.lock",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
        ],
        Store::Python => &["uv.lock", "poetry.lock"],
        // No supported lockfile describes the packages Bower installs.
        Store::Bower => &[],
    };
    let mut paths = names
        .iter()
        .map(|name| parent.join(name))
        .collect::<Vec<_>>();
    if matches!(kind, Store::Python) {
        for entry in fs::read_dir(root.join(parent))? {
            probe::remaining(until)?;
            let name = entry?.file_name();
            if name
                .to_str()
                .is_some_and(|name| name.starts_with("requirements") && name.ends_with(".txt"))
            {
                paths.push(parent.join(name));
            }
        }
    }
    paths
        .into_iter()
        .filter_map(|path| match regular_lockfile(&root.join(&path)) {
            Ok(true) => Some(Ok(path)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

fn regular_lockfile(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Ok(path.metadata()?.is_file()),
        Ok(meta) => Ok(meta.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
