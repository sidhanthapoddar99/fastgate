//! One moment of a checkout, in which many commands are followed.

use super::super::reach::{Checkout, Names, Reach, Sources, followed, followed_to_doubt};
use super::Command;
use crate::verdict_cache::words::canonical;
use fastgate_cache::files::Files;
use fastgate_workspace::config::Loaded;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

type FollowKey = (Vec<Command>, BTreeMap<String, String>);
pub(super) type FollowSummary = Arc<(BTreeSet<String>, Option<String>)>;

/// The checkout at one moment, with the scripts that somebody read in it, each once.
pub struct Look {
    pub(super) checkout: Box<dyn Checkout>,
    sources: Sources,
    /// The project's main folder as the config has it, its canonical form, and below the
    /// checkout's top.
    project: (PathBuf, PathBuf, PathBuf),
    /// Every name of the project that Git listed, when somebody else asked it.
    names: Option<Vec<String>>,
    /// Cached `(words, first_computed)` per `(commands, env)` so multiple check passes never follow
    /// the same command set twice.
    followed_cache: Mutex<BTreeMap<FollowKey, FollowSummary>>,
}

impl Look {
    pub(super) fn new(loaded: &Loaded, checkout: Box<dyn Checkout>) -> Self {
        let whole = canonical(&loaded.root);
        let below = whole
            .strip_prefix(checkout.root())
            .unwrap_or(&whole)
            .to_owned();
        Self {
            project: (loaded.root.clone(), whole, below),
            checkout,
            sources: Sources::new(&loaded.root, &loaded.project.cache),
            names: None,
            followed_cache: Mutex::default(),
        }
    }

    /// A look with the names that Git gave already: every file of a project that is the whole
    /// checkout. It reads only the scripts.
    pub fn of_names(loaded: &Loaded, names: Vec<String>) -> Self {
        let known = Names::new(canonical(&loaded.root), names);
        let names = Some(known.all().to_vec());
        Self {
            names,
            ..Self::new(loaded, Box::new(known))
        }
    }

    /// A look with the names that Git gave already for the whole checkout at `checkout_root`. It
    /// reads only the scripts that commands lead to.
    pub fn of_checkout_names(loaded: &Loaded, checkout_root: PathBuf, names: Vec<String>) -> Self {
        let known = Names::new(canonical(&checkout_root), names);
        Self::new(loaded, Box::new(known))
    }

    /// A look with the files that somebody looked at already.
    pub(crate) fn of_files(loaded: &Loaded, files: Arc<Files>) -> Self {
        Self::new(loaded, Box::new(files))
    }

    pub(in crate::verdict_cache) fn checkout(&self) -> &dyn Checkout {
        &*self.checkout
    }

    pub(crate) fn names(&self) -> Option<&[String]> {
        self.names.as_deref()
    }

    /// A whole path, or one from the checkout's top, as the config would have it.
    pub(super) fn whole(&self, path: &Path) -> PathBuf {
        let (root, _, below) = &self.project;
        let path = path.strip_prefix(self.checkout.root()).unwrap_or(path);
        match path.strip_prefix(below) {
            Ok(own) => root.join(own),
            Err(_) => self.checkout.root().join(path),
        }
    }

    /// `path`, a whole one as the config has it, from the checkout's top.
    pub(super) fn below_top(&self, path: &Path) -> PathBuf {
        let (root, _, below) = &self.project;
        match path.strip_prefix(root) {
            Ok(own) => below.join(own),
            Err(_) => path.to_owned(),
        }
    }

    pub(super) fn follow(
        &self,
        commands: impl IntoIterator<Item = Command>,
        env: &BTreeMap<String, String>,
    ) -> Reach {
        followed(&self.sources, &*self.checkout, self.placed(commands, env))
    }

    /// The same, up to the first name that nobody can follow.
    pub(super) fn follow_to_doubt(
        &self,
        commands: impl IntoIterator<Item = Command>,
        env: &BTreeMap<String, String>,
    ) -> Reach {
        followed_to_doubt(&self.sources, &*self.checkout, self.placed(commands, env))
    }

    /// Follows `commands` once per `(commands, env)` and caches `(words, first_computed)`.
    pub(super) fn follow_cached(
        &self,
        commands: &[Command],
        env: &BTreeMap<String, String>,
    ) -> FollowSummary {
        let key = (commands.to_vec(), env.clone());
        if let Some(cached) = self
            .followed_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Arc::clone(cached);
        }
        let reach = self.follow(commands.iter().cloned(), env);
        let summary = Arc::new((reach.words, reach.first_computed));
        self.followed_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, Arc::clone(&summary));
        summary
    }

    /// Returns a cached first computed site if `commands` were already followed, else follows only
    /// up to the first computed site.
    pub(super) fn first_computed_cached(
        &self,
        commands: &[Command],
        env: &BTreeMap<String, String>,
    ) -> Option<String> {
        let key = (commands.to_vec(), env.clone());
        if let Some(cached) = self
            .followed_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return cached.1.clone();
        }
        let mut reach = self.follow_to_doubt(commands.iter().cloned(), env);
        reach.computed.pop_first()
    }

    /// Each command in its real folder, reusing the already-resolved project root.
    fn placed<'a>(
        &'a self,
        commands: impl IntoIterator<Item = Command>,
        env: &'a BTreeMap<String, String>,
    ) -> impl Iterator<Item = (PathBuf, Vec<String>, &'a BTreeMap<String, String>)> {
        let (root, canonical_root, _) = &self.project;
        commands.into_iter().map(move |(folder, words)| {
            let folder = if folder == *root {
                canonical_root.clone()
            } else {
                canonical(&folder)
            };
            (folder, words, env)
        })
    }
}
