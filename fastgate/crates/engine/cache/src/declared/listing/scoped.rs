//! The union of the requested boundaries decides which Git entries need content hashes.
//! Exact inputs discovered later by a tool are stamped separately.

use super::{Listing, Place};
use crate::Unkeyable;
use crate::declared::{Owned, config_named, settings};
use crate::files::Files;
use crate::files::ignored::{Began, Observation};
use crate::globs::GlobScope;
use fastgate_workspace::boundary::{Scope, Tracking};
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::select::Pattern;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Instant;

pub(crate) struct Scopes {
    prefix: PathBuf,
    targets: BTreeMap<String, Scope>,
    reads: GlobScope,
    /// What leads to the targets from outside their boundaries.
    owned: Arc<Owned>,
    /// Whether each target's scope reaches every file its boundaries own.
    whole: bool,
}

impl<'a> Listing<'a> {
    /// A serial run can ask for another target between two decisions. In that
    /// case the earlier look may lack the bytes it needs. Begin a new decision
    /// with its own inventory, keeping earlier snapshots for their own rechecks.
    pub fn after_scoped<'t>(
        place: Arc<Place<'a>>,
        files: &Arc<Files>,
        until: Instant,
        project: &ProjectFile,
        targets: impl IntoIterator<Item = &'t str>,
        confirmed: bool,
    ) -> Result<Self, Unkeyable> {
        let targets: Vec<_> = targets.into_iter().collect();
        if !targets.is_empty() && targets.iter().all(|name| files.covers_target(name)) {
            Self::after(place, files, until)
        } else {
            Self::look_scoped(place, until, project, targets, confirmed)
        }
    }

    /// All targets sharing this look must be named. Their confirmations and
    /// after-snapshots keep using exactly the same path filters. `confirmed` is as for
    /// [`Listing::look`].
    pub fn look_scoped<'t>(
        place: Arc<Place<'a>>,
        until: Instant,
        project: &ProjectFile,
        targets: impl IntoIterator<Item = &'t str>,
        confirmed: bool,
    ) -> Result<Self, Unkeyable> {
        let _list = fastgate_base::trace::span("cache_checkout_list");
        let began = Began::now(&place.repo, confirmed);
        let scopes = Scopes::of(&place, project, (targets, false))?;
        let files = Files::look_with(
            &place.repo,
            &place.folder,
            &place.exclude,
            until,
            Some(Arc::new(scopes)),
            confirmed,
        )?;
        let observed = Observation::of_look(&place.repo, began);
        Ok(Self::of(place, Arc::new(files), Vec::new(), observed))
    }
}

impl Listing<'_> {
    /// Whether a look for `targets` alone, each reaching every file its boundaries own when
    /// `whole`, reads the listed file at a path relative to the checkout's top. This look may
    /// hold more, for the targets beside them, and no key may depend on those.
    pub(crate) fn alone<'t>(
        &self,
        project: &ProjectFile,
        (targets, whole): (impl IntoIterator<Item = &'t str>, bool),
        until: Instant,
    ) -> Result<impl Fn(&str) -> bool, Unkeyable> {
        let files = Arc::clone(&self.files);
        let scope = Scopes::of(&self.place, project, (targets, whole))?;
        let given = files.given(scope.owned(), until)?;
        Ok(move |path: &str| {
            scope.needs(Path::new(path), files.tracking(path))
                || files.place(path).is_some_and(&given)
        })
    }
}

impl Scopes {
    /// The scopes of `targets` and the files their units read, each reaching every file its
    /// boundaries own when `whole`.
    pub(crate) fn of<'t>(
        place: &Place<'_>,
        project: &ProjectFile,
        (targets, whole): (impl IntoIterator<Item = &'t str>, bool),
    ) -> Result<Self, Unkeyable> {
        let targets: BTreeSet<_> = targets.into_iter().collect();
        let prefix = Path::new(&place.repo.prefix);
        let owned = Owned::new((project, place.compiled), prefix, &targets)?;
        let reads = config_named(place.compiled, &targets);
        Self::new((targets, whole), project, &reads, owned)
    }

    /// The scopes of `targets`, each reaching every file its boundaries own when `whole`.
    pub(crate) fn new<'t>(
        (targets, whole): (impl IntoIterator<Item = &'t str>, bool),
        project: &ProjectFile,
        reads: &[Pattern],
        owned: Owned,
    ) -> Result<Self, Unkeyable> {
        let scope = |name: &str| match whole {
            true => Scope::reaching_all(project, name),
            false => Scope::new(project, name),
        };
        let scopes = targets
            .into_iter()
            .map(|name| scope(name).map(|scope| (name.to_owned(), scope)));
        let targets: BTreeMap<_, _> = scopes.collect::<Result<_, _>>().map_err(Unkeyable::new)?;
        if targets.is_empty() {
            return Err(Unkeyable::new("no test boundary to inspect".into()));
        }
        Ok(Self {
            prefix: owned.prefix().to_owned(),
            targets,
            reads: GlobScope::new(reads)?,
            owned: Arc::new(owned),
            whole,
        })
    }

    /// What leads to the targets from outside their boundaries. [`Self::needs`] does not ask it,
    /// because the rules of a listed file are known by its place in the list.
    pub(crate) fn owned(&self) -> &Arc<Owned> {
        &self.owned
    }

    pub(crate) fn covers(&self, target: &str) -> bool {
        self.targets.contains_key(target)
    }

    pub(crate) fn target_names(&self) -> Vec<String> {
        self.targets.keys().cloned().collect()
    }

    /// Whether the scope of `target` reaches every file its boundaries own.
    pub(crate) fn covers_whole(&self, target: &str) -> bool {
        self.whole && self.covers(target)
    }

    /// Whether a target's tests may read `path`, relative to the checkout's top, or what lies behind
    /// or below it: a read names it or a path below it, a rule leads from it to the target, or a
    /// boundary in scope could own it, whatever its filters leave out.
    pub(crate) fn reaches(&self, path: &Path) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        let reached = |name: &str| self.targets.values().any(|scope| scope.reaches(name));
        self.reads.includes(own)
            || self.reads.can_contain(own)
            || fastgate_base::path::slashes(own).is_none_or(|name| reached(&name))
            || self.owned.reaches(path)
    }

    /// Whether a target counts what lies behind the tracked link at `path`, which leads to a file,
    /// or else to a `folder`.
    pub(crate) fn follows(&self, path: &Path, folder: bool) -> bool {
        let rules = || self.owned.deciding(path, Tracking::Tracked);
        match folder {
            true => self.reaches(path),
            false => self.needs(path, Tracking::Tracked) || self.owned.counts(path, &rules()),
        }
    }

    /// A folder may acquire a matching child even if none is present now.
    pub(crate) fn candidate_parent(&self, path: &Path) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return self.prefix.starts_with(path);
        };
        self.reads.includes(own)
            || self.reads.can_contain(own)
            || self.owned.may_hold(own)
            || fastgate_base::path::slashes(own)
                .is_none_or(|name| self.targets.values().any(|scope| scope.may_contain(&name)))
    }

    /// Whether a new child of the folder can count although `.fastignore` leaves it out.
    pub(crate) fn restores_children(&self, path: &Path) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return self.prefix.starts_with(path);
        };
        let may_contain = |name: String| {
            let mut scopes = self.targets.values();
            scopes.any(|scope| scope.may_contain(&name))
        };
        self.reads.includes(own)
            || self.reads.can_contain(own)
            || self.whole && fastgate_base::path::slashes(own).is_none_or(may_contain)
    }

    /// Whether the targets name the listed file at `path` by a glob. Then it counts though a rule
    /// says that nobody reads it, and though a tool makes it and Git would add it.
    pub(crate) fn names(&self, path: &Path) -> bool {
        let own = path.strip_prefix(&self.prefix);
        own.is_ok_and(|own| self.reads.includes(own)) || self.owned.counts(path, &[])
    }

    /// Whether a target's key can count the listed file at `path`, which Git treats as `tracking`,
    /// whatever [`Self::owned`] says of it.
    pub(crate) fn needs(&self, path: &Path, tracking: Tracking) -> bool {
        everywhere(&self.prefix, path) || self.holds(path, tracking)
    }

    /// As [`Self::needs`], but for a file that counts for every target.
    pub(crate) fn holds(&self, path: &Path, tracking: Tracking) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        let Some(name) = own.to_str() else {
            return true;
        };
        self.reads.includes(own)
            || self
                .targets
                .values()
                .any(|scope| scope.matches(name, tracking))
    }
}

/// Whether the key of every target counts the listed file at `path`, relative to the checkout's
/// top, for a project in the folder `prefix`.
pub(crate) fn everywhere(prefix: &Path, path: &Path) -> bool {
    // A lock or toolchain file above the project may configure every target.
    // A sibling's lock only counts for one that uses it.
    let above = path
        .parent()
        .is_some_and(|folder| prefix.starts_with(folder));
    let git_settings = matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(".gitignore" | ".gitmodules" | ".gitattributes")
    );
    let own = path.strip_prefix(prefix).ok().and_then(Path::to_str);
    let cargo = matches!(own, Some(".cargo/config" | ".cargo/config.toml"));
    // Nothing opens a file with a credential's name, so nothing can say who reads it.
    git_settings || above && settings(path) || cargo || fastgate_base::forbidden(path)
}

impl<'a> Listing<'a> {
    /// This moment's look extended to every file Git lists in `target`'s reach, for a target that
    /// may read any of them, or `None` when this look already holds the bytes of each. It is made
    /// from this moment's look, so Git is asked nothing more, and the snapshots of a moment share
    /// it. The extended look of the moment before saves reads and says what moved since; with none,
    /// what moved is what this moment's look found. A look that cannot be extended is an error, so
    /// no pass leaves those files out.
    pub fn reaching_all(
        &self,
        project: &ProjectFile,
        target: &str,
        until: Instant,
    ) -> Result<Option<Arc<Self>>, Unkeyable> {
        if self.files().covers_whole(target) {
            return Ok(None);
        }
        self.extended(target, until, || {
            Scopes::of(&self.place, project, ([target], true))
                .map(Arc::new)
                .map(Some)
        })
    }

    /// All computed launches share one full look per moment, even when
    /// their individual targets would otherwise widen different scopes.
    pub fn checkout(&self, until: Instant) -> Result<Option<Arc<Self>>, Unkeyable> {
        if !self.files.is_scoped() {
            return Ok(None);
        }
        // An empty name cannot identify a configured target.
        self.extended("", until, || Ok(None))
    }

    fn extended(
        &self,
        target: &str,
        until: Instant,
        scope: impl FnOnce() -> Result<Option<Arc<Scopes>>, Unkeyable>,
    ) -> Result<Option<Arc<Self>>, Unkeyable> {
        let cell = {
            let mut cells = self.wide.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(cells.entry(target.to_owned()).or_default())
        };
        let look = || {
            let scopes = scope()?;
            let earlier = self
                .earlier
                .as_ref()
                .and_then(|files| files.widened(target));
            let files = Arc::new(self.files().widen(scopes, earlier.as_deref(), until)?);
            let moved = match &earlier {
                Some(earlier) => files.moved_since(earlier),
                None => self.moved().to_vec(),
            };
            self.files().keep_widened(target, &files);
            // The widened look lists what this one listed, so the same moment's observation and
            // answers hold.
            let observed = Arc::clone(&self.observed);
            Ok(Arc::new(Self {
                paths: Arc::clone(&self.paths),
                ..Self::of(Arc::clone(&self.place), files, moved, observed)
            }))
        };
        cell.get_or_init(look).clone().map(Some)
    }
}
