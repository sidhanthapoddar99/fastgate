//! A read audit: each target runs fresh once under a watch of the whole checkout, and the run
//! tells which of the files it opened its key does not count. It answers from no pass, stores
//! none, and keeps no note, failure or notice that a later run reads.
//!
//! The kernel names no reader, so a file another program opened while the target ran shows up
//! too. Only what existed when the target started and was opened while it ran is seen.

use super::watch::{Moment, Plan, Watch, ordinary_routes};
use super::{Claims, Pending, Run};
use crate::process::redact::Redactor;
use crate::session::{Report, TargetReport};
use crate::verdict_cache::Finished;
use fastgate_base::ignored::build_state;
use fastgate_cache::files::ignored::{cargo_left, cargo_sources};
use fastgate_cache::{Unkeyable, declared::Listing, files::Files, outputs::Outputs};
use fastgate_reuse::observe::{Folders, Gap, Observed};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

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
    #[serde(default)]
    pub roots: BTreeMap<String, Folders>,
    #[serde(default)]
    pub lost_events: bool,
    #[serde(default)]
    pub discovery_truncated: bool,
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
    /// Whether the file is eligible for an ordinary Linux watch. The audit
    /// has a larger watch budget, so an ordinary run can still miss the read.
    pub watched: bool,
    /// Whether it is a program that Cargo left for others to start, and the key does not count its
    /// sources either.
    #[serde(default)]
    pub program: bool,
}

impl Audit {
    fn unwatched(target: &str, why: impl Into<String>) -> Self {
        Self {
            target: target.to_owned(),
            unwatched: Some(why.into()),
            files: Vec::new(),
            unclassified: Vec::new(),
            protected: 0,
            roots: BTreeMap::new(),
            lost_events: false,
            discovery_truncated: false,
            gaps: Vec::new(),
        }
    }

    /// A failed reader or a later failure to classify files cannot erase watch evidence.
    fn coverage(target: &str, observed: &Observed, root: &Path, redactor: &Redactor) -> Self {
        let mut found = Self {
            target: target.to_owned(),
            unwatched: None,
            files: Vec::new(),
            unclassified: Vec::new(),
            protected: 0,
            roots: visible_roots(redactor, &observed.roots),
            lost_events: false,
            discovery_truncated: false,
            gaps: Vec::new(),
        };
        for gap in &observed.gaps {
            let text = super::notice::gap_text(gap, root, redactor);
            if matches!(gap, Gap::Unavailable(_)) {
                found.unwatched = Some(text);
            } else {
                found.lost_events |= matches!(gap, Gap::Lost(_));
                found.discovery_truncated |= matches!(gap, Gap::DiscoveryLimit);
                found.gaps.push(text);
            }
        }
        found
    }
}

/// What the audit of a target sees of its steps. Each has a watch of its own, because fastgate reads
/// files too between them.
#[derive(Default)]
pub(in crate::verdict_cache) struct Steps {
    plan: Option<Plan>,
    now: Watch,
    opened: BTreeSet<PathBuf>,
    gaps: Vec<Gap>,
}

impl Steps {
    /// Adds what they opened to what their target did.
    fn join(&mut self, observed: &mut Observed) {
        observed.changed.append(&mut self.opened);
        observed.gaps.append(&mut self.gaps);
    }
}

/// What the look before the run knew, to sort the files the watch saw.
pub(super) struct Sorting<'a> {
    pub(super) redactor: &'a Redactor,
    /// The checkout's top, which `observed` paths begin with.
    pub(super) root: &'a Path,
    /// The project's folder relative to the top.
    pub(super) prefix: &'a Path,
    /// Whether Git lists the file at a path relative to the top.
    pub(super) listed: &'a dyn Fn(&Path) -> bool,
    /// Whether an ordinary run watches the ignored file at a path relative to the top.
    pub(super) watched: &'a mut dyn FnMut(&Path) -> bool,
    /// Whether the key counts the file at an absolute path.
    pub(super) claims: &'a dyn Fn(&Path) -> bool,
    /// Whether the file at an absolute path is a program of Cargo's that the key counts in no way.
    pub(super) program: &'a dyn Fn(&Path) -> bool,
}

/// The audit of `target` from what its watch saw. A watch that could not start is no audit,
/// because an empty list would read as a target that read nothing.
pub(super) fn audit(target: &str, observed: Observed, sorting: &mut Sorting<'_>) -> Audit {
    let mut found = Audit::coverage(target, &observed, sorting.root, sorting.redactor);
    if found.unwatched.is_some() {
        return found;
    }
    let Observed {
        stable, changed, ..
    } = observed;
    let opened: BTreeSet<PathBuf> = stable.into_iter().chain(changed).collect();
    let claims = sorting.claims;
    for path in opened.iter().filter(|path| !claims(path)) {
        sorting.record(path, &mut found);
    }
    found
}

/// Keep the largest trees visible without shipping a directory inventory to the CLI.
/// A single component cannot collide with the labels containing a slash.
fn visible_roots(
    redactor: &Redactor,
    roots: &BTreeMap<PathBuf, Folders>,
) -> BTreeMap<String, Folders> {
    const LIMIT: usize = 32;
    let mut totals = BTreeMap::<String, Folders>::new();
    let mut trees: Vec<_> = roots.iter().collect();
    trees.sort_by_key(|(_, folders)| std::cmp::Reverse(folders.listed));
    for (index, (path, folders)) in trees.into_iter().enumerate() {
        let key = if path.as_os_str().is_empty() {
            ".".to_owned()
        } else if index >= LIMIT {
            "./other".to_owned()
        } else {
            redactor
                .visible_ignored(path)
                .filter(|name| !name.contains(char::is_control))
                .unwrap_or_else(|| "./protected".to_owned())
        };
        *totals.entry(key).or_default() += *folders;
    }
    totals
}

impl Sorting<'_> {
    /// The file at the absolute `path` as the audit names it. Git's own files are no input.
    fn record(&mut self, path: &Path, found: &mut Audit) {
        let program = (self.program)(path);
        let Ok(relative) = path.strip_prefix(self.root) else {
            return;
        };
        if relative
            .components()
            .any(|part| part == Component::Normal(".git".as_ref()))
        {
            return;
        }
        // The redactor also withholds names that cannot be represented as UTF-8.
        let Some(path) = self.redactor.visible_ignored(relative) else {
            found.protected += 1;
            return;
        };
        let own = match relative.strip_prefix(self.prefix) {
            Ok(own) if own == relative => Some(path.clone()),
            Ok(own) => match self.redactor.visible_ignored(own) {
                Some(name) => Some(name),
                None => {
                    found.protected += 1;
                    return;
                }
            },
            Err(_) => None,
        };
        let listed = (self.listed)(relative);
        found.files.push(Unclaimed {
            path,
            own,
            listed,
            watched: !listed && (self.watched)(relative),
            program,
        });
    }
}

impl Run<'_> {
    /// Makes this run a read audit: each target runs fresh under a watch of the whole checkout,
    /// and the run stores no pass and keeps nothing that a later run reads.
    pub fn audit_reads(&mut self) {
        self.audit = true;
    }

    pub(crate) fn auditing(&self) -> bool {
        self.audit
    }

    pub(super) fn plan_audit(&self, pending: &mut Pending) {
        let before = &pending.before;
        pending.watch = Watch::plan_wide(&before.files, &before.outputs);
    }

    /// Prepares the watch plan for recipes that run before `targets` during a `--reads` audit.
    pub fn audit_recipes(&mut self, targets: &[String]) {
        if !self.audit {
            return;
        }
        let leaves: Vec<&str> = targets
            .iter()
            .flat_map(|target| self.loaded.config.execution_names(target))
            .collect();
        if let Ok((files, outputs)) = self.audit_inputs(&leaves)
            && let Watch::Planned(plan) = Watch::plan_wide(&files, &outputs)
        {
            self.stepped.plan = Some(plan);
        }
    }

    /// From here on, each step runs for `target` alone. A pass rests on what they read as well.
    pub(crate) fn audit_steps_of(&mut self, target: &str) {
        if self.audit
            && let Some(Watch::Planned(plan)) = self.watch_for(target)
        {
            let plan = plan.clone();
            self.stepped.plan = Some(plan);
        }
    }

    pub fn step_starts(&mut self) {
        if let Some(plan) = &self.stepped.plan {
            self.stepped.now = Watch::Planned(plan.clone());
            self.stepped.now.advance(Moment::Start);
        }
    }

    pub fn step_ends(&mut self) {
        let Some(seen) = std::mem::take(&mut self.stepped.now).observed() else {
            return;
        };
        self.stepped.opened.extend(seen.stable);
        self.stepped.opened.extend(seen.changed);
        // A step makes files, so a folder that changed is no gap. One that cannot be watched is a
        // gap of the target's own watch too.
        let gaps = seen.gaps.into_iter();
        let gaps = gaps.filter(|gap| !matches!(gap, Gap::Folder { .. }));
        self.stepped.gaps.extend(gaps);
    }

    /// Plan after lookup so refusals before and during snapshotting share one wide watch
    /// per leaf. A refused leaf never needs a key or a tool query for the audit.
    pub(crate) fn plan_unkeyed(&mut self, mut leaves: Vec<&str>) {
        leaves.retain(|name| !self.pending.contains_key(*name));
        if leaves.is_empty() {
            return;
        }
        let inputs = self.audit_inputs(&leaves);
        for name in leaves {
            match &inputs {
                Ok((files, outputs)) => {
                    self.unkeyed
                        .insert(name.into(), Watch::plan_wide(files, outputs));
                }
                Err(why) => self.refuse(name, why.0.clone()),
            }
        }
    }

    /// A mixed group already has a checkout listing. If no leaf reached lookup,
    /// take one listing for the group so the watch knows which folders hold source.
    fn audit_inputs(&self, leaves: &[&str]) -> Result<(Arc<Files>, Arc<Outputs>), Unkeyable> {
        let files = match &self.files {
            Some(files) => Arc::clone(files),
            None => {
                let listing = Listing::look_scoped(
                    Arc::clone(&self.place),
                    crate::verdict_cache::snapshot::until(),
                    &self.loaded.project,
                    leaves.iter().copied(),
                    false,
                )?;
                Arc::clone(listing.files())
            }
        };
        let prefix = Path::new(&self.place.repo.prefix);
        let outputs = Outputs::new(files.root(), prefix, &[], &self.place.exclude, &[])?;
        Ok((files, Arc::new(outputs)))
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
        let Some(mut observed) = std::mem::take(&mut pending.watch).observed() else {
            return Some(Audit::unwatched(name, "the target did not start"));
        };
        self.stepped.join(&mut observed);
        let claims = match self.claims(target, &pending) {
            Ok(claims) => claims,
            Err(why) => {
                let redactor = self.redactor();
                let mut found =
                    Audit::coverage(name, &observed, pending.before.files.root(), redactor);
                found.unwatched.get_or_insert_with(|| redactor.apply(&why));
                return Some(found);
            }
        };
        Some(self.sorted(name, observed, &pending, &claims))
    }

    fn without_key(&mut self, target: &TargetReport, watch: Watch) -> Audit {
        let name = &target.name;
        let Some(mut observed) = watch.observed() else {
            return Audit::unwatched(name, "the target did not start");
        };
        self.stepped.join(&mut observed);
        // Compiler evidence stands on its own. For everything else, retain
        // the open without inventing a missing input or a config suggestion.
        let compiled = super::compiled(&self.loaded.root, target).ok();
        let mut sorting = Sorting {
            redactor: self.redactor(),
            root: &self.place.repo.top,
            prefix: Path::new(&self.place.repo.prefix),
            listed: &|_| false,
            watched: &mut |_| false,
            claims: &|path| {
                self.excluded_read(path)
                    || build_state(path)
                    || compiled.as_ref().is_some_and(|set| set.contains(path))
            },
            program: &|_| false,
        };
        let mut found = audit(name, observed, &mut sorting);
        if found.unwatched.is_none() {
            found.gaps.push(format!("the input key for `{name}` could not be verified, so opened files may already count"));
            found.unclassified = std::mem::take(&mut found.files)
                .into_iter()
                .map(|file| file.path)
                .collect();
        }
        found
    }

    fn sorted(
        &self,
        name: &str,
        mut observed: Observed,
        pending: &Pending,
        claims: &Claims,
    ) -> Audit {
        let files = &pending.before.files;
        let prefix = Path::new(&self.place.repo.prefix);
        let reach = self.watch_reach(name, pending);
        let uncovered = pending.before.inputs().whole().uncovered();
        let mut watched = ordinary_routes(
            reach,
            uncovered,
            &pending.before.outputs,
            std::mem::take(&mut observed.marked),
        );
        // Old-form steps make their outputs anew before each run; for recipes, `counts_made`
        // returns the exact outputs counted for `name` (respecting narrowed `reads`), while each
        // recipe's own `reads` and command scripts already count for its key.
        let config = &self.loaded.config;
        let above = self.above.get(name).map_or(&[][..], Vec::as_slice);
        let prereqs = config.prerequisites_for(name, above);
        let prereq_reads: Vec<_> = prereqs
            .iter()
            .flat_map(|(_, prereq)| prereq.read_patterns())
            .collect();
        let reads_declared = fastgate_cache::declared::maker(&self.loaded.root, &prereq_reads).ok();
        let mut prereq_scripts = BTreeSet::new();
        for (_, prereq) in &prereqs {
            if matches!(prereq, fastgate_workspace::config::Prerequisite::Recipe(_)) {
                let cwd = prereq.cwd(&self.loaded.root);
                let writes =
                    fastgate_cache::declared::maker(&self.loaded.root, &prereq.made_patterns())
                        .ok();
                for text in prereq.arg_words().into_iter().chain(prereq.env_values()) {
                    for word in crate::verdict_cache::each_word(text) {
                        for rel in crate::verdict_cache::named_paths(&self.loaded.root, &cwd, word)
                        {
                            let abs = self.loaded.root.join(rel);
                            if !writes.as_ref().is_some_and(|writes| writes(&abs)) {
                                prereq_scripts.insert(abs);
                            }
                        }
                    }
                }
            }
        }
        let step_outputs: Vec<_> = prereqs
            .iter()
            .filter(|(_, prereq)| {
                matches!(prereq, fastgate_workspace::config::Prerequisite::Step(_))
            })
            .flat_map(|(_, prereq)| prereq.made_patterns())
            .collect();
        let makes = fastgate_cache::declared::maker(&self.loaded.root, &step_outputs).ok();
        let made = self.counts_made(name);
        // A build that says what it read answers for its own programs. Else the key does, as for a
        // command that calls Cargo or a step or recipe that may.
        let alone =
            !config.has_prerequisites_with_above(name, above) && !claims.compiled.is_empty();
        let source = |path: &Path| match alone {
            true => claims.compiled.contains(path),
            false => {
                claims.holds(path)
                    || prereq_scripts.contains(path)
                    || reads_declared
                        .as_ref()
                        .is_some_and(|declared| declared(path))
            }
        };
        let program = |path: &Path| cargo_left(path) && cargo_sources(path, source) == Some(false);
        let mut sorting = Sorting {
            redactor: self.redactor(),
            root: files.root(),
            prefix,
            listed: &|relative| files.lists(relative),
            watched: &mut watched,
            claims: &|path| {
                claims.holds(path)
                    || self.excluded_read(path) && !program(path)
                    || build_state(path)
                    || makes.as_ref().is_some_and(|makes| makes(path))
                    || made(path)
                    || prereq_scripts.contains(path)
                    || reads_declared
                        .as_ref()
                        .is_some_and(|declared| declared(path))
                    || cargo_sources(path, source) == Some(true)
            },
            program: &program,
        };
        audit(name, observed, &mut sorting)
    }
}

#[cfg(test)]
mod tests;
