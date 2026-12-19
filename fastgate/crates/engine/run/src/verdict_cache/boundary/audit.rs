//! A read audit: each target runs fresh once under a watch of the whole checkout, and the run
//! tells which of the files it opened its key does not count. It answers from no pass, stores
//! none, and keeps no note, failure or notice that a later run reads.
//!
//! The kernel names no reader, so a file another program opened while the target ran shows up
//! too. Only what existed when the target started and was opened while it ran is seen.

use super::watch::{Reach, Watch};
use super::{Claims, Pending, Run};
use crate::session::{Report, TargetReport};
use crate::verdict_cache::Finished;
use fastgate_reuse::observe::{Gap, Observed};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// What a read audit found for one target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    pub target: String,
    /// Why nothing was watched: the target did not run, its key could not be made, or the watch
    /// could not start. `None` when the target ran under the watch.
    pub unwatched: Option<String>,
    /// The files the target opened that its key does not count, sorted by path.
    pub files: Vec<Unclaimed>,
    /// Visible opens with no complete input key to compare against.
    #[serde(default)]
    pub unclassified: Vec<String>,
    #[serde(default)]
    pub protected: usize,
    /// What could not be watched, so the list may miss files there.
    pub gaps: Vec<String>,
}

/// One file a target opened that its key does not count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unclaimed {
    /// Relative to the checkout's top, with `/`.
    pub path: String,
    /// Relative to the project's folder, where the config's paths begin; `None` outside it.
    pub own: Option<String>,
    /// Whether Git lists the file, tracked or one it would add; otherwise Git ignores it.
    pub listed: bool,
    /// For a file Git ignores: whether an ordinary run on Linux watches it, so that an open adds
    /// its content to the pass.
    pub watched: bool,
}

impl Audit {
    fn unwatched(target: &str, why: impl Into<String>) -> Self {
        Self {
            target: target.to_owned(),
            unwatched: Some(why.into()),
            files: Vec::new(),
            unclassified: Vec::new(),
            protected: 0,
            gaps: Vec::new(),
        }
    }
}

/// What the look before the run knew, to sort the files the watch saw.
pub(super) struct Sorting<'a> {
    pub(super) redactor: &'a crate::process::redact::Redactor,
    /// The checkout's top, which `observed` paths begin with.
    pub(super) root: &'a Path,
    /// The project's folder relative to the top.
    pub(super) prefix: &'a Path,
    /// Whether Git lists the file at a path relative to the top.
    pub(super) listed: &'a dyn Fn(&Path) -> bool,
    /// Whether an ordinary run watches the ignored file at a path relative to the top.
    pub(super) watched: &'a dyn Fn(&Path) -> bool,
    /// Whether the key counts the file at an absolute path.
    pub(super) claims: &'a dyn Fn(&Path) -> bool,
}

/// The audit of `target` from what its watch saw. A watch that could not start is no audit,
/// because an empty list would read as a target that read nothing.
pub(super) fn audit(target: &str, observed: Observed, sorting: &Sorting<'_>) -> Audit {
    let Observed {
        stable,
        changed,
        gaps,
        ..
    } = observed;
    let mut said = Vec::new();
    for gap in gaps {
        if let Gap::Unavailable(_) = gap {
            return Audit::unwatched(
                target,
                super::notice::gap_text(&gap, sorting.root, sorting.redactor),
            );
        }
        said.push(super::notice::gap_text(
            &gap,
            sorting.root,
            sorting.redactor,
        ));
    }
    let opened: BTreeSet<PathBuf> = stable.into_iter().chain(changed).collect();
    let files = opened.iter().filter(|path| !(sorting.claims)(path));
    let mut files: Vec<_> = files.filter_map(|path| sorting.sort(path)).collect();
    let total = files.len();
    let visible = |name: &str| sorting.redactor.visible_ignored(Path::new(name)).is_some();
    files.retain(|file| visible(&file.path) && file.own.as_deref().is_none_or(visible));
    Audit {
        target: target.to_owned(),
        unwatched: None,
        protected: total - files.len(),
        unclassified: Vec::new(),
        files,
        gaps: said,
    }
}

impl Sorting<'_> {
    /// The file at the absolute `path` as the audit names it. Git's own files are no input.
    fn sort(&self, path: &Path) -> Option<Unclaimed> {
        let relative = path.strip_prefix(self.root).ok()?;
        if relative
            .components()
            .any(|part| part == Component::Normal(".git".as_ref()))
        {
            return None;
        }
        let listed = (self.listed)(relative);
        let own = relative.strip_prefix(self.prefix).ok();
        Some(Unclaimed {
            path: fastgate_base::path::slashes(relative)?,
            own: own.and_then(fastgate_base::path::slashes),
            listed,
            watched: !listed && (self.watched)(relative),
        })
    }
}

impl Run<'_> {
    /// Makes this run a read audit: each target runs fresh under a watch of the whole checkout,
    /// and the run stores no pass and keeps nothing that a later run reads.
    pub fn audit_reads(&mut self) {
        self.audit = true;
    }

    pub(super) fn plan_audit(&self, pending: &mut Pending) {
        let before = &pending.before;
        pending.watch = Watch::plan_wide(&before.files, &before.outputs);
    }

    /// Keep the checkout listing from this exact lookup, even if the
    /// ignored-file budget prevented the target from obtaining a key.
    pub(in crate::verdict_cache) fn plan_unkeyed(
        &mut self,
        target: &str,
        files: &std::sync::Arc<fastgate_cache::files::Files>,
    ) {
        let prefix = Path::new(&self.place.repo.prefix);
        if let Ok(outputs) = fastgate_cache::outputs::Outputs::new(
            files.root(),
            prefix,
            &[],
            &self.place.exclude,
            &[],
        ) {
            let watch = Watch::plan_wide(files, &std::sync::Arc::new(outputs));
            self.unkeyed.insert(target.into(), watch);
        }
    }

    /// What each target the run looked up opened that its key does not count. Nothing is stored,
    /// kept or remembered.
    pub(in crate::verdict_cache) fn finish_audit(mut self, report: &Report) -> Finished {
        let leaves = std::mem::take(&mut self.leaves);
        let mut audits = Vec::new();
        for target in report.targets.iter().chain(&leaves) {
            audits.extend(self.audit(target));
        }
        Finished {
            audits,
            ..Finished::default()
        }
    }

    /// The audit of `target`, or `None` for one the run never looked up, such as a target made
    /// of parts, whose parts are audited each.
    fn audit(&mut self, target: &TargetReport) -> Option<Audit> {
        let name = &target.name;
        if let Some(watch) = self.unkeyed.remove(name) {
            return Some(self.without_key(target, watch));
        }
        let Some(mut pending) = self.pending.remove(name) else {
            let (_, note) = self.decisions.get(name)?;
            return Some(Audit::unwatched(name, self.redactor().apply(&note.why)));
        };
        let Some(observed) = std::mem::take(&mut pending.watch).observed() else {
            return Some(Audit::unwatched(name, "the target did not start"));
        };
        let claims = match self.claims(target, &pending) {
            Ok(claims) => claims,
            Err(why) => return Some(Audit::unwatched(name, self.redactor().apply(&why))),
        };
        Some(self.sorted(name, observed, &pending, &claims))
    }

    fn without_key(&self, target: &TargetReport, watch: Watch) -> Audit {
        let name = &target.name;
        let Some(observed) = watch.observed() else {
            return Audit::unwatched(name, "the target did not start");
        };
        // Compiler evidence stands on its own. For everything else, retain
        // the open without inventing a missing input or a config suggestion.
        let compiled = super::compiled(&self.loaded.root, target).ok();
        let sorting = Sorting {
            redactor: self.redactor(),
            root: &self.place.repo.top,
            prefix: Path::new(&self.place.repo.prefix),
            listed: &|_| false,
            watched: &|_| false,
            claims: &|path| compiled.as_ref().is_some_and(|set| set.contains(path)),
        };
        let mut found = audit(name, observed, &sorting);
        if found.unwatched.is_none() {
            found.gaps.push(format!("the input key for `{name}` could not be verified, so opened files may already count"));
            found.unclassified = std::mem::take(&mut found.files)
                .into_iter()
                .map(|file| file.path)
                .collect();
        }
        found
    }

    fn sorted(&self, name: &str, observed: Observed, pending: &Pending, claims: &Claims) -> Audit {
        let files = &pending.before.files;
        let prefix = Path::new(&self.place.repo.prefix);
        let reach = Reach::of(&self.loaded.project, &self.place.repo.prefix, name);
        let uncovered = pending
            .before
            .inputs()
            .whole()
            .map_or(&[][..], |w| w.uncovered());
        let watched = |relative: &Path| {
            let mut entries = relative.ancestors();
            entries.any(|entry| {
                uncovered
                    .binary_search_by(|known| known.as_path().cmp(entry))
                    .is_ok()
                    && reach.holds(entry)
            })
        };
        let sorting = Sorting {
            redactor: self.redactor(),
            root: files.root(),
            prefix,
            listed: &|relative| files.lists(relative),
            watched: &watched,
            claims: &|path| claims.holds(path),
        };
        audit(name, observed, &sorting)
    }
}

#[cfg(test)]
mod tests;
