//! Committed boundaries, and the watch on ignored files the key of a boundary's target leaves out.
//! What the watch sees can add an ignored file to a pass or keep this run's pass from being
//! stored. It never narrows the declared inputs, changes which targets an edit selects, or deletes
//! an earlier pass. A file Git lists is never watched: the kernel names no reader, and any program
//! on the machine may read a listed file during a run.

mod audit;
mod compiled;
mod learned;
mod notice;
mod observed;
mod watch;

pub(super) use audit::Steps;
pub use audit::{Audit, Unclaimed};
pub use compiled::warning as compiled_warning;
pub(super) use learned::Recorded;
pub(super) use watch::Watch;

use super::{Pending, Run, always_runs, reach::starts};
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::Whole;
use fastgate_diag::{Diagnostic, codes::config::CTEST_READS};
use fastgate_reuse::observe::Observed;
use fastgate_workspace::config::{Loaded, Reuse, RunKind};
use fastgate_workspace::git::Repo;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// A loaded layer can supply several targets. Verify the exact bytes
/// parsed by the loader once, sharing the answer across snapshot workers.
#[derive(Default)]
pub(super) struct Contracts(OnceLock<Result<BTreeSet<String>, Unkeyable>>);

impl Contracts {
    fn verified(loaded: &Loaded, repo: &Repo) -> Result<BTreeSet<String>, Unkeyable> {
        let names = loaded
            .config_files()
            .filter_map(|file| fastgate_base::path::slashes(file.strip_prefix(&loaded.root).ok()?))
            .chain(
                loaded
                    .project
                    .fastignore
                    .files()
                    .filter(|f| *f != ".fastignore")
                    .map(str::to_owned),
            )
            .collect::<Vec<_>>();
        let ids = repo.committed_blobs(&names).map_err(Unkeyable::new)?;
        let mut verified = BTreeSet::new();
        let mut filtered = BTreeMap::new();
        for (name, id) in ids {
            let Some(bytes) = loaded.loaded_bytes(&loaded.root.join(&name)) else {
                continue;
            };
            if fastgate_cache::input::matches_blob(bytes, &id) {
                verified.insert(name);
            } else {
                filtered.insert(name, (id, bytes));
            }
        }
        verified.extend(
            repo.converted_declarations(&filtered)
                .map_err(Unkeyable::new)?,
        );
        Ok(verified)
    }

    /// Why no pass of `target` may be reused yet: a file that declares what its key counts is not
    /// the one at `HEAD`, so nobody reviewed that promise. The key holds the counted files and the
    /// settings themselves, so the run still stores its pass, and the commit of the same files
    /// finds it. A `check` declares nothing in a boundary, so only the ignore rules concern it.
    pub(super) fn draft(
        &self,
        loaded: &Loaded,
        repo: &Repo,
        (target, check): (&str, bool),
    ) -> Option<String> {
        let rules = self.rules(loaded, repo);
        let declared = rules.and_then(|()| match check {
            true => Ok(()),
            false => self.check(loaded, repo, target),
        });
        declared.err().map(|why| why.0)
    }

    fn rules(&self, loaded: &Loaded, repo: &Repo) -> Result<(), Unkeyable> {
        if let Some(path) = &loaded.missing_rule {
            return Err(Unkeyable::new(format!(
                "commit the removal of `{path}` before reusing a pass"
            )));
        }
        for file in loaded.project.fastignore.files() {
            if !self
                .0
                .get_or_init(|| Self::verified(loaded, repo))
                .as_ref()
                .map_err(Clone::clone)?
                .contains(file)
            {
                return Err(Unkeyable::new(format!(
                    "commit `{file}` before relying on its ignore rules"
                )));
            }
        }
        Ok(())
    }

    fn check(&self, loaded: &Loaded, repo: &Repo, target: &str) -> Result<(), Unkeyable> {
        let mut files = loaded.declaring(target).into_iter();
        files.try_for_each(|file| self.is_committed((loaded, repo), file))
    }

    /// Whether a file that says what a key counts is the one at `HEAD`. `None` is no file at all.
    fn is_committed(
        &self,
        (loaded, repo): (&Loaded, &Repo),
        file: Option<&Path>,
    ) -> Result<(), Unkeyable> {
        let why = || {
            let why = "`paths`, `reads` and `writes` must be committed in the project";
            Unkeyable::new(why.into())
        };
        let path = file.ok_or_else(why)?;
        let own = match path.is_absolute() {
            true => path.strip_prefix(&loaded.root).map_err(|_| why())?,
            false => path,
        };
        let relative = fastgate_base::path::slashes(own).ok_or_else(why)?;
        let verified = self.0.get_or_init(|| Self::verified(loaded, repo));
        if !verified.as_ref().map_err(Clone::clone)?.contains(&relative) {
            return Err(Unkeyable::new(format!(
                "commit `{relative}` before relying on its boundaries"
            )));
        }
        Ok(())
    }
}

/// What the key of a target counts as its run ends: a file of the key, a tool's stamp of a file,
/// a file its build read, or a file an earlier pass learned, each by its absolute path.
struct Claims<'p> {
    compiled: BTreeSet<PathBuf>,
    stamped: BTreeSet<PathBuf>,
    whole: &'p Whole,
    /// The checkout's top, below which `learned` names its files.
    top: &'p Path,
    learned: &'p Recorded,
}

impl Claims<'_> {
    fn holds(&self, path: &Path) -> bool {
        self.compiled.contains(path)
            || self.stamped.contains(path)
            || self.whole.answers_for(path)
            || self.whole.target_writes(path)
            || self.learned.holds(self.top, path)
    }
}

/// A compiler-proved file already contributes its bytes through the independent
/// stamp checked before publication and on lookup. Its open is claimed.
fn compiled(root: &Path, target: &TargetReport) -> Result<BTreeSet<PathBuf>, String> {
    let mut covered = BTreeSet::new();
    if let Some(inputs) = &target.compiled_inputs {
        for path in inputs.files.keys() {
            let found = fastgate_cache::input::resolve_compiled_links(root, path)?;
            covered.insert(found.path);
        }
    }
    Ok(covered)
}

/// The project owns the declaration even on a host with no open observer.
pub fn platform_warning(loaded: &Loaded) -> Option<Diagnostic> {
    (loaded.project.warnings.runtime_watch && !fastgate_reuse::observe::AVAILABLE).then(|| {
        Diagnostic::warning(&fastgate_diag::codes::config::NO_RUNTIME_WATCH,
            "This computer relies on the committed boundaries and `reads`, because only Linux watches what they leave out. Look through `paths`, `reads` and `.fastignore` before you rely on saved passes.")
    })
}

/// The warning of all `command` targets that call CTest and may keep a pass, when `asked` holds one.
/// Its words are the same for each, so a run says it once.
pub fn ctest_warning<'t>(
    loaded: &Loaded,
    mut asked: impl Iterator<Item = &'t String>,
) -> Option<Diagnostic> {
    let blind = |name: &&String| {
        let run = &loaded.config.runs[*name];
        let RunKind::Command { argv, .. } = &run.kind else {
            return false;
        };
        let prereqs = loaded.config.prerequisites(name);
        let mut calls = prereqs
            .into_iter()
            .flat_map(|(_, prereq)| prereq.run_commands())
            .chain([argv.as_slice()]);
        let keeps = loaded.config.reuse != Reuse::Nothing && !always_runs(loaded, name);
        keeps && calls.any(|words| starts(words, "ctest"))
    };
    asked.find(blind)?;
    let names = loaded.config.runs.keys().filter(blind);
    let names: Vec<_> = names.map(String::as_str).collect();
    let cause = format!(
        "a command runs CTest in `{}`, so a pass there counts no header that the boundary and \
         `reads` leave out. The tests of a boundary with `language: c` count every header that the \
         compiler read",
        names.join("`, `")
    );
    Some(Diagnostic::warning(&CTEST_READS, cause))
}

/// Recipe-made file opens and listed folders captured from the runtime watch
/// before `conclude_watch` drops recipe outputs from `observed.stable`.
#[derive(Debug, Default)]
pub(super) struct MadeWatch {
    /// Relative paths (from project root) of recipe-made files opened during the run.
    pub(super) opened: BTreeSet<String>,
    /// Relative paths (from project root, `""` for root) of folders listed during the run.
    pub(super) listed: BTreeSet<String>,
    /// Relative paths (from project root, `""` for root) of folders that had a full directory watch.
    pub(super) watched_dirs: BTreeSet<String>,
    /// True when the watch ran on a supported host and had zero gaps.
    pub(super) complete: bool,
}

/// Why a run stores no pass of a target that passed.
pub(super) struct Withheld {
    pub(super) why: String,
    /// The ignored files that were read and changed, relative to the checkout's top.
    pub(super) changed: Vec<PathBuf>,
}

impl Withheld {
    pub(super) fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            changed: Vec::new(),
        }
    }
}

impl Run<'_> {
    /// Plans the watch of a target that runs fresh: the ignored entries its key leaves out, in
    /// its reach, as they were at the last look before it starts.
    pub(super) fn plan_watch(&self, target: &str, pending: &mut Pending) {
        if self.audit {
            return self.plan_audit(pending);
        }
        let start = pending.start();
        let whole = start.inputs().whole();
        let reach = self.watch_reach(target, pending);
        let root = start.files.root();
        let makes = Arc::new(self.step_makes(target));
        let clients = if self.fake_containers(target) {
            let run = &self.loaded.config.runs[target];
            let cwd = run.cwd.as_deref().unwrap_or(&self.loaded.root);
            let search = fastgate_cache::declared::search(&pending.environment);
            super::containers::clients(root, cwd, &search)
        } else {
            Vec::new()
        };
        let watch = Watch::plan(
            root,
            whole.uncovered(),
            (&start.outputs, makes),
            &reach,
            clients,
        );
        pending.watch = watch;
    }

    fn fake_containers(&self, target: &str) -> bool {
        self.loaded
            .project
            .target
            .get(target)
            .is_some_and(|def| def.value.fake_containers)
    }

    /// Whether a recipe before `target` says that it makes the file at an absolute path.
    pub(super) fn step_makes(&self, target: &str) -> impl Fn(&Path) -> bool + use<> {
        let config = &self.loaded.config;
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let made = config.made_patterns(target, above);
        let makes = fastgate_cache::declared::maker(&self.loaded.root, &made).ok();
        move |path| makes.as_ref().is_some_and(|makes| makes(path))
    }

    fn watch_reach(&self, target: &str, pending: &Pending) -> watch::Reach {
        if pending.before.computed.is_empty() {
            watch::Reach::of(self.loaded, &self.place.repo.prefix, target)
        } else {
            watch::Reach::checkout()
        }
    }

    fn watch_for(&mut self, target: &str) -> Option<&mut Watch> {
        if self.audit
            && let Some(watch) = self.unkeyed.get_mut(target)
        {
            return Some(watch);
        }
        self.pending
            .get_mut(target)
            .map(|pending| &mut pending.watch)
    }

    /// The target starts: its planned watch begins.
    pub(crate) fn target_starts(&mut self, target: &str) {
        if let Some(watch @ Watch::Planned(_)) = self.watch_for(target) {
            let _watch = fastgate_base::trace::target_span("cache_input_watch", target);
            watch.advance(watch::Moment::Start);
        }
    }

    /// The target ended: its watch stops, so what later targets of the run do is not its own.
    pub(crate) fn target_ends(&mut self, target: &str) {
        if let Some(watch) = self.watch_for(target) {
            watch.advance(watch::Moment::End);
        }
    }

    /// A parent watch can still report a single excluded file in a mixed directory.
    fn excluded_read(&self, path: &Path) -> bool {
        path.strip_prefix(&self.loaded.root)
            .is_ok_and(|p| self.loaded.project.fastignore.skips(p, false))
    }

    /// What the key of `target`, whose look before its run is in `pending`, counts.
    fn claims<'p>(
        &self,
        target: &TargetReport,
        pending: &'p Pending,
    ) -> Result<Claims<'p>, String> {
        let stamps = pending.before.inputs().stamps().iter();
        Ok(Claims {
            compiled: compiled(&self.loaded.root, target)?,
            stamped: stamps
                .map(|stamp| stamp.path_from(&self.loaded.root))
                .collect(),
            whole: pending.before.inputs().whole(),
            top: pending.before.files.root(),
            learned: &pending.learned,
        })
    }

    pub(super) fn warn_platform_once(&mut self) {
        if let Some(warning) = platform_warning(self.loaded)
            && self.store.first_watch_notice(&self.loaded.root)
        {
            self.wrong.push(warning);
        }
    }

    /// Why the run stores no pass of `target`, which passed: what the watch saw, and what became of
    /// the files its last pass learned. Both looks end before anything is said, so one run names every
    /// file. What the watch adds to the pass goes into `pending`.
    pub(super) fn withheld(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<Withheld> {
        let watched = self.conclude_watch(target, pending);
        let learned = self.recheck_learned(target, pending);
        match (watched, learned) {
            (Some(mut watched), Some(learned)) => {
                let named = |path: &PathBuf| watched.changed.contains(path);
                let more: Vec<_> = learned.changed.into_iter().filter(|p| !named(p)).collect();
                watched.changed.extend(more);
                Some(watched)
            }
            (watched, learned) => watched.or(learned),
        }
    }

    /// The first of `paths`, which the watch on `target` saw, that neither its key nor what its
    /// build read holds.
    fn beside<'o>(
        &self,
        target: &TargetReport,
        pending: &Pending,
        mut paths: impl Iterator<Item = &'o PathBuf>,
    ) -> Option<&'o Path> {
        let inputs = pending.before.inputs();
        let built = target.compiled_inputs.as_ref();
        let stamped = |path: &Path| {
            let mut stamps = inputs.stamps().iter();
            stamps.any(|stamp| stamp.path_from(&self.loaded.root) == path)
        };
        let beside = paths.find(|path| {
            !(inputs.whole().answers_for(path)
                || self.excluded_read(path)
                || fastgate_base::ignored::build_state(path)
                || built.is_some_and(|built| built.files.contains_key(*path))
                || stamped(path))
        });
        beside.map(PathBuf::as_path)
    }

    /// Takes out what others open beside `target`, because the watch does not see who opened a file:
    /// each one that a recipe wrote meanwhile for which `target` does not wait, and, where no boundary
    /// of `target` holds it, each one of a recipe that a target beside it waits for.
    fn leave_to_others(&self, target: &str, pending: &Pending, observed: &mut Observed) {
        let recipes = &self.loaded.config.recipes;
        let others = recipes.made_by_others(target);
        let theirs = |path: &Path| self.own(path).is_some_and(|own| others.holds(&own));
        observed.changed.retain(|path| !theirs(path));
        if self.beside.is_empty() || !pending.before.computed.is_empty() {
            return;
        }
        let beside = recipes.made_beside(target, &self.beside);
        let repo = &self.place.repo;
        let reach = watch::Reach::named(self.loaded, &repo.prefix, target);
        let theirs = |path: &Path| self.own(path).is_some_and(|own| beside.holds(&own));
        let named = |path: &Path| path.strip_prefix(&repo.top).is_ok_and(|at| reach.owns(at));
        observed.stable.retain(|path| !theirs(path) || named(path));
    }

    fn build_made_watch(
        &self,
        target: &str,
        observed: &Observed,
        made: &dyn Fn(&Path) -> bool,
    ) -> Option<MadeWatch> {
        if self.loaded.config.recipes.needed([target]).is_empty() {
            return None;
        }
        let opened = observed
            .stable
            .iter()
            .chain(&observed.changed)
            .filter(|path| made(path))
            .filter_map(|path| self.own(path))
            .collect();
        let listed = observed
            .listed
            .iter()
            .filter_map(|path| self.own(path))
            .collect();
        let watched_dirs = observed
            .watched_dirs
            .iter()
            .filter_map(|path| self.own(path))
            .collect();
        Some(MadeWatch {
            opened,
            listed,
            watched_dirs,
            complete: fastgate_reuse::observe::AVAILABLE && observed.gaps.is_empty(),
        })
    }

    /// What the watch on `target` adds to its pass, and why the run stores none, if so. Only a
    /// passing target can store a pass, so only its watch costs a stamp or a warning.
    fn conclude_watch(&mut self, target: &TargetReport, pending: &mut Pending) -> Option<Withheld> {
        let mut observed = std::mem::take(&mut pending.watch).observed()?;
        if self.fake_containers(&target.name) {
            let opened = observed.stable.iter().chain(&observed.changed);
            let top = pending.start().files.root();
            if !observed.gaps.is_empty() || opened.into_iter().any(|file| !file.starts_with(top)) {
                return Some(Withheld::new(
                    "an installed container client was opened or its watch was incomplete despite `container-images: []`",
                ));
            }
        }
        self.leave_to_others(&target.name, pending, &mut observed);
        // A recipe output is already counted by the recipe's fact when read unchanged;
        // if modified during the test itself, it stays in `observed.changed` so FG6038 names it.
        let captured = {
            let made = self.counts_made(&target.name);
            let captured = self.build_made_watch(&target.name, &observed, &made);
            observed.stable.retain(|path| !made(path));
            captured
        };
        if let Some(captured) = captured {
            self.made_watch.insert(target.name.clone(), captured);
        }
        if target.status != TargetStatus::Passed && !self.has_program_rows(&target.name) {
            let opened = observed.stable.iter().chain(&observed.changed);
            pending.unread |= self.beside(target, pending, opened).is_some();
            return None;
        }
        self.warn_gaps(&observed.gaps);
        if self.has_program_rows(&target.name)
            && let Some(came) = self.beside(target, pending, observed.came.iter())
        {
            let top = &self.place.repo.top;
            let own = came.strip_prefix(top).unwrap_or(came);
            let file = self.redactor().ignored_description(own);
            pending.program_withheld = Some(format!("{file} came while they ran"));
        }
        if observed.stable.is_empty() && observed.changed.is_empty() {
            return None;
        }
        let claims = match self.claims(target, pending) {
            Ok(claims) => claims,
            Err(why) => return Some(Withheld::new(format!("{why}, so no pass is stored"))),
        };
        let root = pending.before.files.root();
        let mut done = {
            let view = observed::View {
                redactor: self.redactor(),
                root,
                claims: &|path| {
                    let listed = |own| pending.before.files.lists(own);
                    claims.holds(path)
                        || self.excluded_read(path)
                        || fastgate_base::ignored::build_state(path)
                        || path.strip_prefix(root).is_ok_and(listed)
                },
            };
            observed::conclude(observed, &view, observed::BOUND)
        };
        if let Some(stamped) = &mut done.stamped {
            let (count, first) = self.unnamed(&target.name, (root, &done.learned));
            stamped.count = count;
            if let Some(first) = first {
                stamped.first = first;
            }
            if let Some((first, recipe)) = self.forgets(&target.name, (root, &done.learned)) {
                (stamped.first, stamped.recipe) = (first, Some(recipe));
            }
            if stamped.count + stamped.private.len() + stamped.left_out > 0 {
                self.warn_stamped(&target.name, stamped);
            }
        }
        pending.observed.extend(done.stamps);
        pending.learned.learn(&done.learned);
        let changed = done.changed;
        done.withhold.map(|why| Withheld { why, changed })
    }
}
