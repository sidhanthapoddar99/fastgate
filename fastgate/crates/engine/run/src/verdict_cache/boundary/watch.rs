//! The watch on the ignored files a target's key leaves out, from the target's start to its end.
//! Only a target that runs fresh is watched: a hit starts nothing and watches nothing.

use fastgate_cache::files::Files;
use fastgate_cache::outputs::{Outputs, TAG, tagged};
use fastgate_reuse::observe::{self, Marker, Observed, Observer, Watched};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::project::ProjectFile;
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
    Armed(Observer),
    Ended(Observed),
}

/// What moves a watch: its target starts or ends.
#[derive(Clone, Copy)]
pub(in crate::verdict_cache) enum Moment {
    Start,
    End,
}

/// The ignored entries to watch, absolute, and the target's outputs, which nobody watches.
pub(in crate::verdict_cache) struct Plan {
    entries: Vec<PathBuf>,
    outputs: Arc<Outputs>,
    /// For a wide watch, the look at the checkout whose top is the one entry: a folder that holds
    /// a file Git lists is source, and every other folder is ignored or empty.
    listed: Option<Arc<Files>>,
}

/// Where a target's tests may read a file nobody named: its boundary's paths and those of every
/// boundary it uses, through `uses`, whatever their filters leave out. A target with no boundary
/// reaches its whole project. An ignored file out of reach is not watched, like a listed one.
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
    pub(in crate::verdict_cache) fn of(project: &ProjectFile, prefix: &str, target: &str) -> Self {
        let bounded = project
            .target
            .get(target)
            .is_some_and(|t| t.value.boundary.is_some());
        Self {
            prefix: PathBuf::from(prefix),
            scope: bounded.then(|| Scope::new(project, target).ok()).flatten(),
        }
    }

    /// Whether `entry`, relative to the checkout's top, is in reach.
    pub(in crate::verdict_cache) fn holds(&self, entry: &Path) -> bool {
        let Ok(own) = entry.strip_prefix(&self.prefix) else {
            return false;
        };
        let reaches =
            |scope: &Scope| fastgate_base::path::slashes(own).is_none_or(|own| scope.reaches(&own));
        self.scope.as_ref().is_none_or(reaches)
    }
}

impl Watch {
    /// The watch of `uncovered`, ignored entries relative to `root` that the key leaves out, in
    /// the target's reach and not among its `outputs`. Nothing left to watch, or a host with no
    /// observer, plans nothing.
    pub(in crate::verdict_cache) fn plan(
        root: &Path,
        uncovered: &[PathBuf],
        outputs: &Arc<Outputs>,
        reach: &Reach,
    ) -> Self {
        if !observe::AVAILABLE || uncovered.is_empty() {
            return Self::Idle;
        }
        let near = uncovered.iter().filter(|entry| reach.holds(entry));
        let entries = near.map(|entry| root.join(entry));
        let entries: Vec<PathBuf> = entries
            .filter(|path| !outputs.prune_ignored(path))
            .collect();
        if entries.is_empty() {
            return Self::Idle;
        }
        let outputs = Arc::clone(outputs);
        Self::Planned(Plan {
            entries,
            outputs,
            listed: None,
        })
    }

    /// The wide watch of a read audit: every folder of the checkout `files` looked at, listed or
    /// ignored, except the target's `outputs`. A host with no observer plans nothing.
    pub(in crate::verdict_cache) fn plan_wide(files: &Arc<Files>, outputs: &Arc<Outputs>) -> Self {
        if !observe::AVAILABLE {
            return Self::Idle;
        }
        Self::Planned(Plan {
            entries: vec![files.root().to_owned()],
            outputs: Arc::clone(outputs),
            listed: Some(Arc::clone(files)),
        })
    }

    /// A planned watch starts with its target; a running one ends with it. Any other pair moves
    /// nothing.
    pub(in crate::verdict_cache) fn advance(&mut self, moment: Moment) {
        *self = match (std::mem::take(self), moment) {
            (Self::Planned(plan), Moment::Start) => Self::Armed(plan.arm()),
            (Self::Armed(observer), Moment::End) => Self::Ended(observer.finish()),
            (state, _) => state,
        };
    }

    /// Whether the watch is planned or running.
    pub(in crate::verdict_cache) fn watching(&self) -> bool {
        matches!(self, Self::Planned(_) | Self::Armed(_))
    }

    /// What the watch saw, ending it if it still runs. `None` when it never started.
    pub(in crate::verdict_cache) fn observed(self) -> Option<Observed> {
        match self {
            Self::Armed(observer) => Some(observer.finish()),
            Self::Ended(observed) => Some(observed),
            Self::Idle | Self::Planned(_) => None,
        }
    }
}

impl Plan {
    /// One `symlink_metadata` per entry says whether it is a folder to enter or a single file.
    /// Every folder below an ignored entry is ignored too, so the outputs of ignored paths prune
    /// it; a wide watch asks [`wide_prune`] instead. A folder whose listing shows a cache tag is
    /// asked once whether the tag is a real one.
    fn arm(self) -> Observer {
        let (mut roots, mut files) = (Vec::new(), Vec::new());
        for entry in self.entries {
            match std::fs::symlink_metadata(&entry) {
                Ok(meta) if meta.is_dir() => roots.push(entry),
                Ok(meta) if meta.is_file() => files.push(entry),
                _ => {}
            }
        }
        let (outputs, listed) = (self.outputs, self.listed);
        let bound = match listed {
            Some(_) => observe::WIDE,
            None => observe::FOLDERS,
        };
        let prune = |folder: &Path| match &listed {
            Some(listed) => wide_prune(listed, &outputs, folder),
            None => outputs.prune_ignored(folder),
        };
        let watched = Watched {
            roots: &roots,
            files: &files,
            prune: &prune,
            cache: Some(Marker {
                name: TAG,
                marks: &tagged,
            }),
        };
        Observer::arm_bounded(watched, bound)
    }
}

/// Whether a wide watch leaves the absolute `folder` out: a folder that holds a listed file is
/// source, which only a tool's root or an excluded name takes out; any other folder is ignored or
/// empty, where a cache's name and a step's outputs take it out too. Git's own folder holds no
/// listed file and is on the list of caches.
fn wide_prune(listed: &Files, outputs: &Outputs, folder: &Path) -> bool {
    let own = folder.strip_prefix(listed.root()).unwrap_or(folder);
    match listed.holds_folder(own) {
        true => outputs.prune(folder),
        false => outputs.prune_ignored(folder),
    }
}

#[cfg(test)]
mod tests;
