//! The watch on the ignored files a target's key leaves out, from the target's start to its end.
//! Only a target that runs fresh is watched: a hit starts nothing and watches nothing.

use crate::verdict_cache::snapshot::until;
use fastgate_base::ignored::CACHE_TAG;
use fastgate_cache::files::Files;
use fastgate_cache::outputs::{ANY, Outputs, cache_name, tagged};
use fastgate_reuse::observe::{self, Marker, Observed, Observer, Watched};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::Loaded;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where one target's watch stands. Every move goes through [`Watch::advance`], and
/// [`Watch::observed`] ends it.
#[derive(Default)]
pub(in crate::verdict_cache) enum Watch {
    /// Nothing to watch.
    #[default]
    Idle,
    /// What to watch once the target starts.
    Planned(Plan),
    Armed(Observer, Vec<PathBuf>),
    Ended(Observed, Vec<PathBuf>),
}

impl Watch {
    /// The ignored entries planned to be watched for this target.
    pub(in crate::verdict_cache) fn planned(&self) -> &[PathBuf] {
        match self {
            Self::Idle => &[],
            Self::Planned(plan) => &plan.entries,
            Self::Armed(_, entries) | Self::Ended(_, entries) => entries,
        }
    }

    pub(in crate::verdict_cache) fn plan_ref(&self) -> Option<&Plan> {
        match self {
            Self::Planned(plan) => Some(plan),
            Self::Idle | Self::Armed(..) | Self::Ended(..) => None,
        }
    }
}

/// What moves a watch: its target starts (optionally with a coordinator-collected folder listing)
/// or ends.
#[derive(Clone, Copy)]
pub(in crate::verdict_cache) enum Moment<'a> {
    Start(Option<&'a observe::Listing>),
    End,
}

/// Whether a recipe before the target says that it makes the file at an absolute path.
pub(in crate::verdict_cache) type Makes = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// The ignored entries to watch, absolute, and the target's outputs. Nobody watches those, but for
/// what a recipe `makes`.
#[derive(Clone)]
pub(in crate::verdict_cache) struct Plan {
    entries: Vec<PathBuf>,
    outputs: Arc<Outputs>,
    makes: Makes,
    /// For a wide watch, the look at the checkout whose top is the one entry: a folder that holds
    /// a file Git lists is source, and every other folder is ignored or empty.
    listed: Option<Arc<Files>>,
}

/// Where a target's tests may read a file nobody named: its boundary's paths and those of every
/// other boundary whose files count for it, such as through `uses`, whatever their filters leave
/// out. A target with no boundary reaches its whole project. An ignored file out of reach is not
/// watched, like a listed one. A recipe may write anywhere in the project, so a target that waits
/// for one reaches all of it.
pub(in crate::verdict_cache) struct Reach {
    /// The project's folder relative to the checkout's top, where the boundary paths begin.
    prefix: PathBuf,
    /// `None` for the whole project.
    scope: Option<Scope>,
}

impl Reach {
    pub(in crate::verdict_cache) fn checkout() -> Self {
        Self {
            prefix: PathBuf::new(),
            scope: None,
        }
    }

    /// The reach of `target`. A boundary that does not compile already kept the target from
    /// having a key, so it never gets here; the whole project stands in for it.
    pub(in crate::verdict_cache) fn of(loaded: &Loaded, prefix: &str, target: &str) -> Self {
        let mut reach = Self::named(loaded, prefix, target);
        if !loaded.config.recipes.of(target).is_empty() {
            reach.scope = None;
        }
        reach
    }

    /// The part of the reach that the boundaries name, whatever a recipe writes elsewhere.
    pub(in crate::verdict_cache) fn named(loaded: &Loaded, prefix: &str, target: &str) -> Self {
        let config = (&loaded.project, &loaded.compiled);
        let bounded = loaded
            .project
            .target
            .get(target)
            .is_some_and(|t| t.value.boundary.is_some());
        Self {
            prefix: PathBuf::from(prefix),
            scope: bounded
                .then(|| Scope::counted(config, target, &[]).ok())
                .flatten(),
        }
    }

    /// Whether `entry`, relative to the checkout's top, is in reach, or a path below it could be.
    pub(in crate::verdict_cache) fn holds(&self, entry: &Path) -> bool {
        self.asks(entry, Scope::reaches)
    }

    /// Whether the file `path`, relative to the checkout's top, is itself in reach.
    pub(in crate::verdict_cache) fn owns(&self, path: &Path) -> bool {
        self.asks(path, Scope::owns)
    }

    fn asks(&self, path: &Path, scope: impl Fn(&Scope, &str) -> bool) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        let own = fastgate_base::path::slashes(own);
        let mut asked = self.scope.iter();
        asked.all(|of| own.as_deref().is_none_or(|own| scope(of, own)))
    }
}

/// Whether an ignored open in a wide audit would be reached by the ordinary
/// watch. A file can be a watch entry in its own right. Otherwise a directory
/// entry covers it only through folders that the ordinary walk enters.
pub(super) fn ordinary_routes<'a>(
    reach: Reach,
    uncovered: &'a [PathBuf],
    outputs: &'a Outputs,
    marked: std::collections::BTreeSet<PathBuf>,
) -> impl FnMut(&Path) -> bool + 'a {
    let entry = move |path: &Path| {
        uncovered
            .binary_search_by(|known| known.as_path().cmp(path))
            .is_ok()
            && reach.holds(path)
    };
    let mut known = std::collections::BTreeMap::<PathBuf, bool>::new();
    move |file| {
        if entry(file) && outputs.ignored(file).is_none() {
            return true;
        }
        let mut visited = Vec::new();
        let mut watched = false;
        for folder in file.ancestors().skip(1) {
            if let Some(&covered) = known.get(folder) {
                watched = covered;
                break;
            }
            visited.push(folder);
            if marked.contains(folder) || outputs.ignored(folder).is_some() {
                break;
            }
            if entry(folder) {
                watched = true;
                break;
            }
        }
        for folder in visited {
            known.insert(folder.to_owned(), watched);
        }
        watched
    }
}

impl Watch {
    /// The watch of `uncovered`, ignored entries relative to `root` that the key leaves out, in
    /// the target's reach and not among its `outputs`, except what a recipe `makes`. Nothing left
    /// to watch, or a host with no observer, plans nothing.
    pub(in crate::verdict_cache) fn plan(
        root: &Path,
        uncovered: &[PathBuf],
        (outputs, makes): (&Arc<Outputs>, Makes),
        reach: &Reach,
    ) -> Self {
        if !observe::AVAILABLE || uncovered.is_empty() {
            return Self::Idle;
        }
        let near = uncovered.iter().filter(|entry| reach.holds(entry));
        let entries = near.map(|entry| root.join(entry));
        let entries: Vec<PathBuf> = entries
            .filter(|path| makes(&path.join(ANY)) || !outputs.prune_ignored(path))
            .collect();
        if entries.is_empty() {
            return Self::Idle;
        }
        let outputs = Arc::clone(outputs);
        Self::Planned(Plan {
            entries,
            outputs,
            makes,
            listed: None,
        })
    }

    /// The wide watch of a read audit: every folder of the checkout `files` looked at, listed or
    /// ignored, including mixed build trees. A folder that `.fastignore` leaves out stays shut, but
    /// each program that Cargo left there is watched, because a test may start it. A host with no
    /// observer plans nothing.
    pub(in crate::verdict_cache) fn plan_wide(files: &Arc<Files>, outputs: &Arc<Outputs>) -> Self {
        if !observe::AVAILABLE {
            return Self::Idle;
        }
        // The key asked Git the same a moment ago. Without an answer now, nothing is said of them.
        let programs = files.programs_left_out(until()).unwrap_or_default();
        Self::Planned(Plan {
            entries: [vec![files.root().to_owned()], programs].concat(),
            outputs: Arc::clone(outputs),
            makes: Arc::new(|_| false),
            listed: Some(Arc::clone(files)),
        })
    }

    /// A planned watch starts with its target; a running one ends with it. Any other pair moves
    /// nothing.
    pub(in crate::verdict_cache) fn advance(&mut self, moment: Moment<'_>) {
        *self = match (std::mem::take(self), moment) {
            (Self::Planned(plan), Moment::Start(listing)) => {
                let entries = plan.entries.clone();
                Self::Armed(plan.arm(listing), entries)
            }
            (Self::Armed(observer, entries), Moment::End) => {
                Self::Ended(observer.finish(), entries)
            }
            (state, _) => state,
        };
    }

    /// What the watch saw, ending it if it still runs. `None` when it never started.
    pub(in crate::verdict_cache) fn observed(self) -> Option<Observed> {
        match self {
            Self::Armed(observer, _) => Some(observer.finish()),
            Self::Ended(observed, _) => Some(observed),
            Self::Idle | Self::Planned(_) => None,
        }
    }
}

impl Plan {
    fn prunes(&self, folder: &Path) -> bool {
        if let Some(listed) = &self.listed {
            return wide_prune(listed, &self.outputs, folder);
        }
        let makes_all = |at: &Path| (self.makes)(&at.join(ANY));
        // A folder below the one in which an output of a recipe begins.
        let below = makes_all(folder) && (self.makes)(&folder.with_file_name(ANY));
        if below {
            // A package manager, a build or another tool keeps files of its own under these names.
            let owned = |at: &Path| {
                let name = at.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| {
                    matches!(name, "node_modules" | "target") || cache_name(name)
                })
            };
            return folder.ancestors().any(|at| owned(at) && makes_all(at));
        }
        !makes_all(folder) && self.outputs.prune_ignored(folder)
    }

    /// One `symlink_metadata` per entry says whether it is a folder to enter or a single file.
    /// Every folder below an ignored entry is ignored too, so the outputs of ignored paths prune
    /// it; a wide watch asks [`wide_prune`] instead. A folder whose listing shows a cache tag is
    /// asked once whether the tag is a real one.
    fn arm(self, listing: Option<&observe::Listing>) -> Observer {
        let prune = |folder: &Path| self.prunes(folder);
        let (mut roots, mut files) = (Vec::new(), Vec::new());
        for entry in &self.entries {
            match std::fs::symlink_metadata(entry) {
                Ok(meta) if meta.is_dir() && (self.listed.is_some() || !prune(entry)) => {
                    roots.push(entry.clone());
                }
                Ok(meta) if meta.is_file() => files.push(entry.clone()),
                _ => {}
            }
        }
        let watched = Watched {
            roots: &roots,
            files: &files,
            prune: &prune,
            cache: Some(Marker {
                name: CACHE_TAG,
                marks: &tagged,
            }),
            listing: self.listed.is_none().then_some(listing).flatten(),
        };
        match self.listed {
            Some(_) => Observer::arm_wide(watched),
            None => Observer::arm(watched),
        }
    }
}

/// Lists the union of all folders that any of `plans` would watch, bounded by [`observe::FOLDERS`].
/// A subfolder is pruned only when every plan prunes it.
pub(in crate::verdict_cache) fn collect_listing(plans: &[&Plan]) -> Option<observe::Listing> {
    if !observe::AVAILABLE || plans.is_empty() {
        return None;
    }
    let _span = fastgate_base::trace::span("cache_collect_watch_listing");
    let mut accepted = std::collections::HashSet::new();
    let mut roots = Vec::new();
    for plan in plans {
        for entry in &plan.entries {
            if accepted.contains(entry) || plan.prunes(entry) {
                continue;
            }
            accepted.insert(entry);
            if std::fs::symlink_metadata(entry).is_ok_and(|meta| meta.is_dir()) {
                roots.push(entry.clone());
            }
        }
    }
    if roots.is_empty() {
        return None;
    }
    let prune = |folder: &Path| plans.iter().all(|plan| plan.prunes(folder));
    let cache = Some(Marker {
        name: CACHE_TAG,
        marks: &tagged,
    });
    observe::Listing::collect(&roots, &prune, cache, observe::FOLDERS)
}

/// A tool root or a cache tag may shelter source or generated inputs next
/// to the build. Only the ordinary pass watch may prune by those proofs.
fn wide_prune(listed: &Files, outputs: &Outputs, folder: &Path) -> bool {
    let own = folder.strip_prefix(listed.root()).unwrap_or(folder);
    outputs.prune_for_audit(own, listed.holds_folder(own))
}

#[cfg(test)]
mod tests;
