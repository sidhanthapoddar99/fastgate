//! What the walk for the hints of `fastgate check` passes over, and where the dependency stores
//! that it meets lead.

use super::{boundary::verify_repo_prefix, refusal};
use crate::Unkeyable;
use fastgate_workspace::config::FastIgnore;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Instant,
};

mod git;
mod hints;
mod links;

use git::GitIgnored;
pub use hints::ignored_hints;
pub(super) use links::verify_workspace_file;

/// Folders of installed packages, which a walk never enters.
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
    git: GitIgnored<'a>,
    stores: BTreeSet<PathBuf>,
    /// Paths of the checkout that a store leads to and nothing has walked yet.
    sources: BTreeSet<PathBuf>,
    until: Instant,
}

impl<'a> Exclusions<'a> {
    fn new(root: &'a Path, git: GitIgnored<'a>, until: Instant) -> Self {
        Self {
            root,
            git,
            stores: BTreeSet::new(),
            sources: BTreeSet::new(),
            until,
        }
    }

    /// Whether the walk leaves `path` out. An ignored store is left out for what it leads to.
    pub(super) fn skip(&mut self, path: &Path, directory: bool) -> Result<bool, Unkeyable> {
        Ok(self.skip_git(path, directory)? || self.git.rules.skips(path, directory))
    }

    fn skip_git(&mut self, path: &Path, may_be_directory: bool) -> Result<bool, Unkeyable> {
        let Some((boundary, directory)) = self.git.boundary(path) else {
            return Ok(false);
        };
        let link = || {
            let meta = self.root.join(boundary).symlink_metadata();
            meta.is_ok_and(|meta| meta.is_symlink())
        };
        if is_store(boundary) && (directory || link()) {
            let store = boundary.to_path_buf();
            self.record_store(&store)?;
            return Ok(true);
        }
        Ok(stays_ignored(self.git.rules, path, may_be_directory))
    }

    pub(super) fn verify_store_prefix(&mut self, start: &Path) -> Result<(), Unkeyable> {
        let store = start.ancestors().filter(|path| is_store(path)).last();
        let Some(store) = store else {
            return Ok(());
        };
        if !self.git.skip(start, true) && !self.git.rules.skips(start, true) {
            return Ok(());
        }
        if self.git.boundary(store).is_some_and(|(at, _)| at == store) {
            return self.record_store(store);
        }
        Err(refusal(
            "the dependency store of a Git-ignored glob prefix could not be verified",
        ))
    }

    pub(super) fn discover_stores(
        &mut self,
        start: &Path,
        excluded: &[&Path],
    ) -> Result<(), Unkeyable> {
        let entries = self.git.entries.clone();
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
        path.ancestors()
            .skip(1)
            .take_while(|parent| parent.starts_with(start))
            .all(|parent| !self.git.skip(parent, true) && !self.git.rules.skips(parent, true))
    }

    pub(super) fn ignores(&self, path: &Path) -> bool {
        self.git.skip(path, true)
    }

    /// Finds what the store at `path` leads to, once.
    fn record_store(&mut self, path: &Path) -> Result<(), Unkeyable> {
        verify_repo_prefix(self.root, path)?;
        if self.stores.insert(path.to_owned()) {
            self.sources
                .extend(links::sources(self.root, path, self.until)?);
        }
        Ok(())
    }

    pub(super) fn next_source(&mut self) -> Option<PathBuf> {
        self.sources.pop_first()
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
