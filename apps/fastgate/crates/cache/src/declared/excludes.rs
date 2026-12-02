//! Prune Git-ignored folders before the owner walk enters them.

use super::{Request, refusal};
use crate::Unkeyable;
use fastgate_git::Repo;
use fastgate_select::{Compiled, Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Instant,
};

mod links;
mod locks;

pub(super) use links::StoreRevision;

#[derive(Default)]
pub(super) struct PrunedInputs {
    pub metadata: BTreeSet<PathBuf>,
    pub interpreters: BTreeSet<PathBuf>,
    pub revisions: BTreeMap<PathBuf, StoreRevision>,
}

#[derive(Clone, Copy)]
enum Store {
    JavaScript,
    Python,
}

const DEFAULTS: &[(&str, Option<Store>)] = &[
    ("node_modules", Some(Store::JavaScript)),
    (".venv", Some(Store::Python)),
    ("venv", Some(Store::Python)),
    ("__pycache__", None),
    (".mypy_cache", None),
    (".ruff_cache", None),
    (".pytest_cache", None),
    (".turbo", None),
    (".parcel-cache", None),
    (".vite", None),
    (".gradle", None),
    (".cache", None),
    (".nx", None),
    (".angular", None),
    ("target", None),
    ("dist", None),
    ("build", None),
    ("out", None),
    (".next", None),
    (".nuxt", None),
    (".output", None),
    (".svelte-kit", None),
    ("coverage", None),
    ("_build", None),
];

pub fn default_excludes() -> impl Iterator<Item = &'static str> {
    DEFAULTS.iter().map(|(name, _)| *name)
}

pub(super) struct Exclusions<'a> {
    root: &'a Path,
    repo: &'a Repo,
    visible: &'a [String],
    names: BTreeMap<&'a str, Option<Store>>,
    compiled: &'a Compiled,
    protected: BTreeSet<PathBuf>,
    ignored: BTreeMap<PathBuf, bool>,
    lockfiles: BTreeSet<PathBuf>,
    inputs: PrunedInputs,
    links: BTreeMap<PathBuf, PathBuf>,
    pruned: BTreeSet<PathBuf>,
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
            compiled: request.compiled,
            protected: std::iter::once(request.cwd)
                .chain(request.protected_dirs.iter().map(PathBuf::as_path))
                .filter_map(|dir| {
                    dir.strip_prefix(request.root)
                        .or_else(|_| dir.strip_prefix(root))
                        .ok()
                })
                .map(Path::to_owned)
                .collect(),
            ignored: BTreeMap::new(),
            lockfiles: BTreeSet::new(),
            inputs: PrunedInputs::default(),
            links: BTreeMap::new(),
            pruned: BTreeSet::new(),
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

    pub(super) fn is_dependency_store(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| self.names.get(name))
            .is_some_and(Option::is_some)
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
        if named.includes(text)
            || self
                .protected
                .iter()
                .any(|directory| directory.starts_with(path))
            || in_nested_repo(self.root, path)?
            || !self.is_ignored(path, text)?
        {
            return Ok(false);
        }
        if let Some(store) = store
            && !self.inputs.revisions.contains_key(path)
        {
            let scan = links::inspect(self.root, path, store, self.until)?;
            self.links.extend(scan.source_links);
            self.inputs.metadata.extend(scan.links);
            self.inputs.metadata.insert(path.to_owned());
            self.inputs.interpreters.extend(scan.interpreters);
            self.inputs.revisions.insert(path.to_owned(), scan.revision);
            self.lockfiles
                .extend(locks::nearest(self.root, path, store, self.until)?);
        }
        self.pruned.insert(path.to_owned());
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

    pub(super) fn into_inputs(
        self,
        found: &BTreeSet<PathBuf>,
    ) -> Result<(BTreeSet<PathBuf>, PrunedInputs), Unkeyable> {
        links::prove(
            self.root,
            &self.links,
            found,
            &self.pruned,
            self.compiled,
            self.until,
        )?;
        Ok((self.lockfiles, self.inputs))
    }
}

fn in_nested_repo(root: &Path, path: &Path) -> Result<bool, Unkeyable> {
    for ancestor in path
        .ancestors()
        .take_while(|path| !path.as_os_str().is_empty())
    {
        let directory = root.join(ancestor);
        let is_dir = match directory.symlink_metadata() {
            Ok(meta) => meta.is_dir(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(refusal("an exclusion's Git boundary could not be verified")),
        };
        if !is_dir {
            continue;
        }
        match directory.join(".git").symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(refusal("an exclusion's Git boundary could not be verified")),
        }
    }
    Ok(false)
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
