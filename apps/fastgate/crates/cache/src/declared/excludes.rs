//! Prune Git-ignored folders before the owner walk enters them.

use super::{Request, boundary::verify_repo_prefix, refusal};
use crate::Unkeyable;
use fastgate_config::CacheSection;
use fastgate_git::Repo;
use fastgate_observe::forbidden;
use fastgate_select::{Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Instant,
};

mod evidence;
mod git;
mod hints;
mod links;
mod locks;

pub(super) use evidence::PrunedInputs;
use evidence::merge_evidence;
pub(super) use git::{Entries, GitIgnored, GlobScope, enabled_for, start as glob_start};
pub use hints::ignored_hints;
pub(super) use links::StoreRevision;
pub(super) use links::verify_workspace_file;

#[derive(Clone, Copy)]
enum Store {
    JavaScript,
    Python,
}

const STORES: &[(&str, Store)] = &[
    ("node_modules", Store::JavaScript),
    (".venv", Store::Python),
    ("venv", Store::Python),
];

const DEFAULTS: &[(&str, Option<Store>)] = &[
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
    STORES
        .iter()
        .map(|(name, _)| *name)
        .chain(DEFAULTS.iter().map(|(name, _)| *name))
}

pub(super) struct Exclusions<'a> {
    root: &'a Path,
    repo: &'a Repo,
    visible: &'a [String],
    names: BTreeMap<&'a str, Option<Store>>,
    protected: BTreeSet<PathBuf>,
    ignored: BTreeMap<PathBuf, bool>,
    git_ignored: Option<GitIgnored>,
    lockfiles: BTreeSet<PathBuf>,
    inputs: PrunedInputs,
    links: BTreeMap<PathBuf, PathBuf>,
    purpose: links::StorePurpose,
    until: Instant,
}

impl<'a> Exclusions<'a> {
    pub(super) fn new(
        request: &Request<'a>,
        root: &'a Path,
        repo: &'a Repo,
        visible: &'a [String],
        until: Instant,
        entries: Option<Entries>,
        unit: &str,
    ) -> Result<Self, Unkeyable> {
        let git_ignored = entries
            .filter(|_| enabled_for(request.project, unit))
            .map(|entries| GitIgnored::new(entries, request.project, unit))
            .transpose()?;
        let mut exclusions = Self::build(
            &request.project.cache,
            root,
            repo,
            visible,
            until,
            git_ignored,
            links::StorePurpose::Key,
        );
        let configured = request.protected_dirs.get(unit).into_iter().flatten();
        exclusions.protected = request
            .targets
            .contains(unit)
            .then_some(request.cwd)
            .into_iter()
            .chain(configured.map(PathBuf::as_path))
            .map(|dir| exclusions.protect(request.root, dir))
            .collect::<Result<_, _>>()?;
        Ok(exclusions)
    }

    fn protect(&self, requested_root: &Path, directory: &Path) -> Result<PathBuf, Unkeyable> {
        let relative = directory
            .strip_prefix(requested_root)
            .or_else(|_| directory.strip_prefix(self.root))
            .map_err(|_| refusal("a protected working directory is outside the project"))?;
        if forbidden(relative) {
            return Err(refusal("a protected working directory is private"));
        }
        if self
            .git_ignored
            .as_ref()
            .is_some_and(|git| git.skips_boundary(relative, true))
        {
            return Err(refusal(&format!(
                "the protected working directory {relative:?} is skipped by Git ignore rules"
            )));
        }
        let path = self.root.join(relative);
        if !path.canonicalize().is_ok_and(|real| real == path) || !path.is_dir() {
            return Err(refusal(&format!(
                "the protected working directory {relative:?} could not be verified inside the project"
            )));
        }
        verify_repo_prefix(self.root, relative)?;
        Ok(relative.to_owned())
    }

    pub(super) fn for_hints(
        cache: &'a CacheSection,
        root: &'a Path,
        repo: &'a Repo,
        until: Instant,
        ignored: GitIgnored,
    ) -> Self {
        Self::build(
            cache,
            root,
            repo,
            &[],
            until,
            Some(ignored),
            links::StorePurpose::Discover,
        )
    }

    fn build(
        cache: &'a CacheSection,
        root: &'a Path,
        repo: &'a Repo,
        visible: &'a [String],
        until: Instant,
        git_ignored: Option<GitIgnored>,
        purpose: links::StorePurpose,
    ) -> Self {
        let mut names = BTreeMap::new();
        if git_ignored.is_some() || cache.default_excludes.value {
            names.extend(STORES.iter().map(|&(name, store)| (name, Some(store))));
        }
        if git_ignored.is_none() && cache.default_excludes.value {
            names.extend(DEFAULTS.iter().copied());
        }
        for name in &cache.exclude {
            names.insert(name.value.as_str(), store_kind(Path::new(&name.value)));
        }
        Self {
            root,
            repo,
            visible,
            names,
            protected: BTreeSet::new(),
            ignored: BTreeMap::new(),
            git_ignored,
            lockfiles: BTreeSet::new(),
            inputs: PrunedInputs::default(),
            links: BTreeMap::new(),
            purpose,
            until,
        }
    }

    pub(super) fn skip_git(
        &mut self,
        path: &Path,
        may_be_directory: bool,
    ) -> Result<bool, Unkeyable> {
        let Some(git) = &self.git_ignored else {
            return Ok(false);
        };
        if !git.skip(path, may_be_directory) {
            return Ok(false);
        }
        let (boundary, directory) = git.boundary(path).expect("an ignored entry");
        if let Some(store) = store_kind(boundary)
            && (directory
                || self
                    .root
                    .join(boundary)
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_symlink()))
        {
            let path = boundary.to_path_buf();
            self.record_store(&path, store)?;
        }
        Ok(true)
    }

    pub(super) fn verify_store_prefix(&mut self, start: &Path) -> Result<(), Unkeyable> {
        let Some(git) = &self.git_ignored else {
            return Ok(());
        };
        let store = start
            .ancestors()
            .filter_map(|path| Some((path, store_kind(path)?)))
            .last();
        let Some((store, kind)) = store else {
            return Ok(());
        };
        if !git.skip(start, true) && !git.excludes_directory(start) {
            return Ok(());
        }
        if git
            .boundary(store)
            .is_some_and(|(boundary, _)| boundary == store)
        {
            self.record_store(store, kind)
        } else {
            Err(refusal(&format!(
                "dependency store {store:?} could not be verified for the Git-ignored glob prefix {start:?}"
            )))
        }
    }

    pub(super) fn discover_stores(
        &mut self,
        start: &Path,
        excluded: &[&Path],
    ) -> Result<(), Unkeyable> {
        let Some(git) = &self.git_ignored else {
            return Ok(());
        };
        let entries = git.entries.clone();
        for (path, _) in entries
            .range(start.to_owned()..)
            .take_while(|(path, _)| path.starts_with(start))
        {
            if store_kind(path).is_some() && self.reaches_store(start, path, excluded) {
                self.skip_git(path, true)?;
            }
        }
        Ok(())
    }

    fn reaches_store(&self, start: &Path, path: &Path, excluded: &[&Path]) -> bool {
        if excluded.iter().any(|directory| path.starts_with(directory)) {
            return false;
        }
        let git = self.git_ignored.as_ref().expect("a Git-ignore walk");
        path.ancestors()
            .skip(1)
            .take_while(|parent| parent.starts_with(start))
            .all(|parent| !git.skip(parent, true) && !git.excludes_directory(parent))
    }

    pub(super) fn skips_private(&self, path: &Path) -> bool {
        self.git_ignored
            .as_ref()
            .is_some_and(|git| git.skip(path, true))
            && path
                .to_str()
                .is_some_and(|text| !self.has_visible_path(text))
    }

    pub(super) fn legacy_owner_walk(&self) -> bool {
        self.git_ignored.is_none()
    }

    pub(super) fn excludes_directory(&self, path: &Path) -> bool {
        self.git_ignored
            .as_ref()
            .is_some_and(|git| git.excludes_directory(path))
    }

    pub(super) fn named(&self, pattern: &Pattern) -> NamedDirs {
        if self.names.is_empty() || self.git_ignored.is_some() {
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
        if self.git_ignored.is_some() {
            return Ok(false);
        }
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
        if let Some(store) = store {
            self.record_store(path, store)?;
        }
        Ok(true)
    }

    fn record_store(&mut self, path: &Path, store: Store) -> Result<(), Unkeyable> {
        if self.inputs.revisions.contains_key(path) {
            return Ok(());
        }
        verify_repo_prefix(self.root, path)?;
        let scan = links::inspect(self.root, path, store, self.until, self.purpose)?;
        self.links.extend(scan.source_links);
        self.inputs.revisions.insert(path.to_owned(), scan.revision);
        if self.purpose == links::StorePurpose::Discover {
            return Ok(());
        }
        merge_evidence(&mut self.inputs.link_stamps, scan.links)?;
        if !self.inputs.link_stamps.contains_key(path) {
            self.inputs.metadata.insert(path.to_owned());
        }
        self.inputs.interpreters.extend(scan.interpreters);
        self.lockfiles
            .extend(locks::nearest(self.root, path, store, self.until)?);
        Ok(())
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

    pub(super) fn next_link(&mut self) -> Option<(PathBuf, PathBuf)> {
        self.links.pop_first()
    }

    pub(super) fn into_inputs(self) -> (BTreeSet<PathBuf>, PrunedInputs) {
        (self.lockfiles, self.inputs)
    }
}

fn store_kind(path: &Path) -> Option<Store> {
    let name = path.file_name()?.to_str()?;
    STORES
        .iter()
        .find_map(|&(store, kind)| (store == name).then_some(kind))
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
