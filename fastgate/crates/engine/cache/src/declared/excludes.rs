//! Prune Git-ignored folders before the owner walk enters them.

use super::{Request, boundary::verify_repo_prefix, refusal};
use crate::Unkeyable;
use fastgate_base::forbidden;
use fastgate_workspace::config::{FastIgnore, project::ProjectFile};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Instant,
};

mod git;
mod hints;
mod links;

pub(super) use git::{Entries, GitIgnored, enabled_for};
pub use hints::ignored_hints;
pub(super) use links::verify_workspace_file;

/// Folders of installed packages. Nothing proves what they hold, so a walk that meets an ignored
/// one refuses the key.
const STORES: &[&str] = &["node_modules", ".venv", "venv"];

const DEFAULTS: &[&str] = &[
    "__pycache__",
    ".mypy_cache",
    ".ruff_cache",
    ".pytest_cache",
    ".turbo",
    ".parcel-cache",
    ".vite",
    ".gradle",
    ".cache",
    ".nx",
    ".angular",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    "coverage",
    "_build",
];

pub fn default_excludes() -> impl Iterator<Item = &'static str> {
    STORES.iter().chain(DEFAULTS).copied()
}

pub(super) struct Exclusions<'a> {
    root: &'a Path,
    repo: Option<&'a Repo>,
    visible: &'a [String],
    names: BTreeSet<&'static str>,
    rules: &'a FastIgnore,
    protected: BTreeSet<PathBuf>,
    ignored: BTreeMap<PathBuf, bool>,
    git_ignored: Option<GitIgnored<'a>>,
    linked: Option<Linked>,
    until: Instant,
}

/// What a walk for hints found in dependency stores. A walk for a key has none.
#[derive(Default)]
struct Linked {
    stores: BTreeSet<PathBuf>,
    /// Paths of the checkout that a store leads to and nothing has walked yet.
    sources: BTreeSet<PathBuf>,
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
            .map(|entries| GitIgnored::new(entries, &request.project.fastignore));
        let mut exclusions = Self::build(
            request.project,
            root,
            Some(repo),
            visible,
            until,
            git_ignored,
            None,
        );
        // The command's own folder is an input whatever its name is.
        exclusions.protected = [exclusions.protect(request.root, request.cwd)?].into();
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
        if !fastgate_base::path::canonical(&path).is_ok_and(|real| real == path) || !path.is_dir() {
            return Err(refusal(&format!(
                "the protected working directory {relative:?} could not be verified inside the project"
            )));
        }
        verify_repo_prefix(self.root, relative)?;
        Ok(relative.to_owned())
    }

    pub(super) fn for_hints(
        project: &'a ProjectFile,
        root: &'a Path,
        repo: &'a Repo,
        until: Instant,
        ignored: GitIgnored<'a>,
    ) -> Self {
        Self::build(
            project,
            root,
            Some(repo),
            &[],
            until,
            Some(ignored),
            Some(Linked::default()),
        )
    }

    pub(super) fn explicit(project: &'a ProjectFile, root: &'a Path, until: Instant) -> Self {
        Self::build(project, root, None, &[], until, None, None)
    }

    fn build(
        project: &'a ProjectFile,
        root: &'a Path,
        repo: Option<&'a Repo>,
        visible: &'a [String],
        until: Instant,
        git_ignored: Option<GitIgnored<'a>>,
        linked: Option<Linked>,
    ) -> Self {
        let mut names: BTreeSet<&str> = BTreeSet::new();
        let cache = &project.cache;
        if git_ignored.is_some() || cache.default_excludes.value {
            names.extend(STORES);
        }
        if git_ignored.is_none() && cache.default_excludes.value {
            names.extend(DEFAULTS);
        }
        Self {
            root,
            repo,
            visible,
            names,
            rules: &project.fastignore,
            protected: BTreeSet::new(),
            ignored: BTreeMap::new(),
            git_ignored,
            linked,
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
        let Some((boundary, directory)) = git.boundary(path) else {
            return Ok(false);
        };
        if is_store(boundary)
            && (directory
                || self
                    .root
                    .join(boundary)
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_symlink()))
        {
            let path = boundary.to_path_buf();
            self.record_store(&path)?;
            return Ok(true);
        }
        Ok(stays_ignored(self.rules, path, may_be_directory))
    }

    pub(super) fn verify_store_prefix(&mut self, start: &Path) -> Result<(), Unkeyable> {
        let Some(git) = &self.git_ignored else {
            return Ok(());
        };
        let store = start.ancestors().filter(|path| is_store(path)).last();
        let Some(store) = store else {
            return Ok(());
        };
        if !git.skip(start, true) && !self.rules.skips(start, true) {
            return Ok(());
        }
        if git
            .boundary(store)
            .is_some_and(|(boundary, _)| boundary == store)
        {
            self.record_store(store)
        } else {
            if [store, start]
                .iter()
                .any(|path| crate::files::ignored::visible_path(path, |_| false).is_none())
            {
                return Err(refusal(
                    "a protected ignored dependency store could not be verified",
                ));
            }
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
            if is_store(path) && self.reaches_store(start, path, excluded) {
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
            .all(|parent| !git.skip(parent, true) && !self.rules.skips(parent, true))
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

    /// A negation can reopen just one file under a default exclusion. In that case
    /// the walk enters the ignored directory but must still leave its siblings out.
    pub(super) fn excluded(&self, path: &Path, directory: bool, named: &NamedDirs) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        if self.rules.skips(path, directory) {
            return true;
        }
        !self.ignored.is_empty()
            && path.ancestors().skip(1).any(|ancestor| {
                self.ignored.get(ancestor) == Some(&true)
                    && ancestor.to_str().is_some_and(|text| !named.includes(text))
            })
            && stays_ignored(self.rules, path, directory)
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
            return Some(self.names.contains(part));
        }
        // Brace alternatives may span a slash. Keep the full walk when splitting a component
        // would cut an alternative in half.
        let component = Pattern {
            glob: part.into(),
            source: pattern.source.clone(),
        };
        let set = PatternSet::new(&[component], "owner directory component", &mut Vec::new())?;
        Some(self.names.iter().any(|name| set.is_match(name)))
    }

    pub(super) fn is_dependency_store(&self, path: &Path) -> bool {
        is_store(path)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| self.names.contains(name))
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
        if !self.names.contains(name)
            || named.includes(text)
            || self
                .protected
                .iter()
                .any(|directory| directory.starts_with(path))
            || in_nested_repo(self.root, path)?
            || !self.is_ignored(path, text)?
        {
            return Ok(false);
        }
        if is_store(path) {
            self.record_store(path)?;
        }
        Ok(stays_ignored(self.rules, path, true))
    }

    /// Refuses the key, or finds what the store leads to for the hints.
    fn record_store(&mut self, path: &Path) -> Result<(), Unkeyable> {
        verify_repo_prefix(self.root, path)?;
        let Some(linked) = &mut self.linked else {
            return Err(refusal(
                "an ignored dependency store has no installed-content proof",
            ));
        };
        if linked.stores.insert(path.to_owned()) {
            let sources = links::sources(self.root, path, self.until)?;
            linked.sources.extend(sources);
        }
        Ok(())
    }

    fn is_ignored(&mut self, path: &Path, text: &str) -> Result<bool, Unkeyable> {
        if let Some(ignored) = self.ignored.get(path) {
            return Ok(*ignored);
        }
        let ignored = !self.has_visible_path(text)
            && self
                .repo
                .ok_or_else(|| refusal("no Git scope for explicit inputs"))?
                .ignores(text)
                .map_err(|_| {
                    if crate::files::ignored::visible_ignored(text, |_| false) {
                        refusal(&format!("Git could not check whether `{text}` is ignored"))
                    } else {
                        refusal("Git could not check whether a protected input is ignored")
                    }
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

    pub(super) fn next_source(&mut self) -> Option<PathBuf> {
        self.linked.as_mut()?.sources.pop_first()
    }
}

/// Both Git and built-in skips must allow a negative rule to reach its match.
fn stays_ignored(rules: &FastIgnore, path: &Path, directory: bool) -> bool {
    !(rules.keeps(path, directory) || directory && rules.may_keep_below(path))
}

fn is_store(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| STORES.contains(&name))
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
