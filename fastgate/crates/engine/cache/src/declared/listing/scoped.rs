//! The union of the requested boundaries decides which Git entries need content hashes.
//! Exact inputs discovered later by a tool are stamped separately.

use super::{Listing, Place};
use crate::Unkeyable;
use crate::declared::{covered_units, settings};
use crate::files::Files;
use crate::globs::GlobScope;
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::select::Pattern;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub(crate) struct Scopes {
    prefix: PathBuf,
    targets: BTreeMap<String, Scope>,
    reads: GlobScope,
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
    ) -> Result<Self, Unkeyable> {
        let targets: Vec<_> = targets.into_iter().collect();
        if !targets.is_empty() && targets.iter().all(|name| files.covers_target(name)) {
            Self::after(place, files, until)
        } else {
            Self::look_scoped(place, until, project, targets)
        }
    }

    /// All targets sharing this look must be named. Their confirmations and
    /// after-snapshots keep using exactly the same path filters.
    pub fn look_scoped<'t>(
        place: Arc<Place<'a>>,
        until: Instant,
        project: &ProjectFile,
        targets: impl IntoIterator<Item = &'t str>,
    ) -> Result<Self, Unkeyable> {
        let _list = fastgate_base::trace::span("cache_checkout_list");
        let targets: BTreeSet<_> = targets.into_iter().collect();
        let units = covered_units(place.compiled, &targets);
        let model = place.compiled.model();
        let reads = units.iter().filter_map(|name| model.targets.get(*name));
        let reads: Vec<_> = reads.flat_map(|unit| unit.inputs().cloned()).collect();
        let scopes = Scopes::new(Path::new(&place.repo.prefix), targets, project, &reads)?;
        let files = Files::look_with(
            &place.repo,
            &place.folder,
            &place.exclude,
            until,
            Some(Arc::new(scopes)),
        )?;
        Ok(Self::of(place, Arc::new(files), Vec::new()))
    }
}

impl Scopes {
    pub(crate) fn new<'t>(
        prefix: &Path,
        targets: impl IntoIterator<Item = &'t str>,
        project: &ProjectFile,
        reads: &[Pattern],
    ) -> Result<Self, Unkeyable> {
        let scopes = targets
            .into_iter()
            .map(|name| Scope::new(project, name).map(|scope| (name.to_owned(), scope)));
        let targets: BTreeMap<_, _> = scopes.collect::<Result<_, _>>().map_err(Unkeyable)?;
        if targets.is_empty() {
            return Err(Unkeyable("no test boundary to inspect".into()));
        }
        Ok(Self {
            prefix: prefix.to_owned(),
            targets,
            reads: GlobScope::new(reads)?,
        })
    }

    pub(crate) fn covers(&self, target: &str) -> bool {
        self.targets.contains_key(target)
    }

    /// Whether a target's tests may read `path`, relative to the checkout's top: a read names it,
    /// or a boundary in scope could own it, whatever its filters leave out.
    pub(crate) fn reaches(&self, path: &Path) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        let reached = |name: &str| self.targets.values().any(|scope| scope.reaches(name));
        self.reads.includes(own)
            || fastgate_base::path::slashes(own).is_none_or(|name| reached(&name))
    }

    pub(crate) fn needs(&self, path: &Path) -> bool {
        // A lock or toolchain file above the project may configure every target.
        // A sibling's lock only counts for one that uses it.
        let above = path
            .parent()
            .is_some_and(|folder| self.prefix.starts_with(folder));
        let git_settings = matches!(
            path.file_name().and_then(|n| n.to_str()),
            Some(".gitignore" | ".gitmodules" | ".gitattributes")
        );
        if git_settings || fastgate_base::forbidden(path) || above && settings(path) {
            return true;
        }
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        let Some(name) = own.to_str() else {
            return true;
        };
        matches!(
            name,
            "fastgate.toml" | ".fastgate/reads.toml" | ".cargo/config" | ".cargo/config.toml"
        ) || self.reads.includes(own)
            || self.targets.values().any(|scope| scope.matches(name))
    }
}
