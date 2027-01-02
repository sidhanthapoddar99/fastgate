//! The graph decides what can be reused. Anything it cannot prove runs.
//!
//! A row holds only what the run knew anyway: no file is read or hashed for it. Where one of its
//! fields is not known, there is no row, and the note of the target says why.

mod decides;
mod rows;

pub(super) use decides::ByGraph;
pub(super) use rows::group_of;

use super::{Choice, Run};
use fastgate_base::env::LEASE_ENV;
use fastgate_cache::graph::{
    Asked, Beside, Folder, Found, Over, ReadFiles, Row, RunNumbers, Scope, Work,
};
use fastgate_cache::ordinary::{VerdictKey, VerdictState};
use fastgate_exec::process::owned;
use fastgate_store::run_graphs::Place;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::RunKind;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The file in a run's folder that says what went wrong with the graph.
pub(super) const LOG: &str = "run-graph.log";

/// The graph of one run, which is opened when it decides its first target.
pub(super) struct Graph<'a> {
    home: &'a Home,
    project: &'a ProjectId,
    /// `None` once the machine is known to keep none.
    beside: OnceLock<Option<Beside>>,
    /// The same one from the first start on, for a stop of this process to find while the run lives.
    began: OnceLock<Arc<Beside>>,
    /// What the run has proved so far. It is written in one go at the end.
    pub(super) rows: Vec<Row>,
    /// The checkout, resolved once.
    root: OnceLock<PathBuf>,
    pub(super) read: Arc<ReadFiles>,
    /// The work of each target that a pass matches.
    pub(super) matched: BTreeMap<String, Work>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(home: &'a Home, project: &'a ProjectId) -> Self {
        Self {
            home,
            project,
            beside: OnceLock::new(),
            began: OnceLock::new(),
            rows: Vec::new(),
            root: OnceLock::new(),
            read: Arc::default(),
            matched: BTreeMap::new(),
        }
    }
}

/// Tells the graph of a failure from wherever it is seen.
pub(crate) struct TellsRed(Beside, Scope);

impl TellsRed {
    pub(crate) fn tell(&self) {
        self.0.red(&self.1);
    }
}

impl Run<'_> {
    /// The way to the graph, for a run that may write into it.
    pub(super) fn graph_beside(&self) -> Option<&Beside> {
        if self.audit {
            return None;
        }
        self.graph.beside.get_or_init(|| self.open_graph()).as_ref()
    }

    fn open_graph(&self) -> Option<Beside> {
        let (home, project) = (self.graph.home.clone(), self.graph.project.clone());
        let common_git_dir = self.common_git_dir.clone();
        let prefix = self.place.repo.prefix.clone();
        // Below a gate its worker is lost with the gate's own share, whose name each process has.
        let holder = std::env::var(LEASE_ENV);
        let numbers = RunNumbers::new(
            self.invocation,
            holder.as_deref().unwrap_or(self.invocation),
        );
        let redactor = self.redactor().clone();
        let selecting = self.selecting;
        let opens = move |of| {
            let place = Place {
                project: &project,
                common_git_dir: &common_git_dir,
                prefix: &prefix,
            };
            // One that is there counts as used, also when a run only asks it.
            if (selecting || of == Folder::IfThere) && !place.folder(&home).is_dir() {
                return Ok(None);
            }
            let folder = place.make(&home).map_err(|why| why.to_string())?;
            let redactor = redactor.clone();
            let masks = move |name: &str| redactor.protects(name).then(|| redactor.apply(name));
            Ok(Some(Found {
                folder,
                numbers,
                masks: Box::new(masks),
            }))
        };
        let log = self.dir.path().join(LOG);
        Beside::deciding(Box::new(opens), Box::new(move |line| say(&log, line)))
    }

    pub(super) fn graph_root(&self) -> &Path {
        let root = &self.loaded.root;
        let real = || fastgate_base::path::canonical(root).unwrap_or_else(|_| root.clone());
        self.graph.root.get_or_init(real)
    }

    pub(super) fn graph_prepare(&mut self) {
        if !self.confirms
            && let Some(beside) = self.graph_beside()
        {
            beside.prepare();
        }
    }

    pub(super) fn graph_matched(&mut self, target: &str, choice: &Choice) {
        if !self.confirms {
            let work = self.graph_work(target, choice);
            self.graph.matched.insert(target.to_owned(), work);
        }
    }

    /// The key that holds the work of `target`: that of a check or a target that always runs is its
    /// own, and that of any other target is the one that a failure is remembered under, which names
    /// neither a filter nor a build.
    fn work_key<'c>(&self, target: &str, choice: &'c Choice) -> &'c VerdictKey {
        match self.native || self.always_runs(target) {
            true => &choice.key,
            false => &choice.failed,
        }
    }

    pub(super) fn graph_work(&self, target: &str, choice: &Choice) -> Work {
        let key = self.work_key(target, choice);
        let work = self.store.graph_work(self.native, key, &choice.failed);
        if self.always_runs(target) {
            work.in_own_scope()
        } else {
            work
        }
    }

    /// Says that `target` is about to run, when it was looked up and may leave a result in the graph.
    pub(super) fn graph_start(&self, target: &str) {
        let always = self.always_runs(target);
        let pending = self.pending.get(target);
        if always && (self.always == super::Always::Runs || pending.is_none()) {
            self.graph_red(&self.always_failed(target));
        } else if let Some(pending) = pending
            && let Some(beside) = self.graph_beside()
        {
            // A run of just part of a target cannot replace a whole pass.
            let replace = always
                || (pending.choice.matched
                    && !self.keeps_to_some(target)
                    && !self.scoped.contains_key(target));
            self.ends_at_stop(beside);
            beside.begin(&self.graph_work(target, &pending.choice), replace);
        }
    }

    /// Has a stop of this process end what it began, as soon as its programs are gone. Each failure
    /// is in the graph from the moment it was seen, so what saw none says nothing. Left open, it
    /// would count as lost, which is a failure.
    fn ends_at_stop(&self, beside: &Beside) {
        self.graph.began.get_or_init(|| {
            let began = Arc::new(beside.clone());
            let ends = Arc::downgrade(&began);
            owned::at_stop(move || {
                if let Some(beside) = ends.upgrade() {
                    beside.finish(Vec::new());
                }
            });
            began
        });
    }

    /// What tells the graph of a failure of `target` while it still runs.
    pub(crate) fn tells_red(&self, target: &str) -> Option<TellsRed> {
        let pending = self.pending.get(target)?;
        if self.always_runs(target) && self.always == super::Always::Runs {
            return None;
        }
        let scope = self.store.graph_scope(self.native, &pending.choice.failed);
        Some(TellsRed(self.graph_beside()?.clone(), scope))
    }

    /// Records a failure over the files in the key.
    pub(super) fn graph_red(&self, failed: &VerdictKey) -> bool {
        self.graph_beside()
            .is_some_and(|graph| graph.invalidate(&self.store.graph_scope(self.native, failed)))
    }

    pub(super) fn graph_withdraw(&self, target: &str) -> bool {
        self.graph_beside()
            .is_some_and(|graph| graph.withdraw(self.native, target))
    }

    /// What this run asks of `target`. Entries that skip a case until a day are in its work. A person
    /// types a filter, which can hold a secret, so only what stands for it goes into the graph, and
    /// the same for the files that a check is kept to.
    fn asked(&self, target: &str) -> Asked {
        let filter = self.kept_to(target);
        let part = match self.scoped.get(target).map(|run| &run.kind) {
            Some(RunKind::Rust(rust)) => Some(&rust.build),
            _ => None,
        };
        if filter.is_empty() && part.is_none() {
            return Asked::All;
        }
        let part = part.map(|build| (&build.packages, &build.features, &build.targets));
        let filter = (!filter.is_empty()).then(|| self.store.graph_print(&filter));
        let words = serde_json::to_vec(&(part, filter));
        Asked::Some(words.expect("lists of text are JSON"))
    }

    /// Keeps `why` the graph gets no row of `target`, unless an earlier reason stands.
    pub(super) fn graph_lacks(&mut self, target: &str, why: &str) {
        if self.graph_beside().is_none() || self.graph.rows.iter().any(|row| row.target() == target)
        {
            return;
        }
        if let Some((_, note)) = self.decisions.get_mut(target) {
            note.told.graph.get_or_insert_with(|| Err(why.to_owned()));
        }
    }

    /// Submit the rows together and close any attempts that gave no result.
    pub(super) fn graph_finish(&mut self) {
        let rows = std::mem::take(&mut self.graph.rows);
        let judged: Vec<Work> = rows
            .iter()
            .filter(|row| !row.is_program())
            .map(|row| row.work().clone())
            .collect();
        let Some(Some(beside)) = self.graph.beside.get() else {
            return;
        };
        let written = beside.finish(rows);
        let mut told = BTreeSet::new();
        for of in written {
            // The first row of a target is that of the files it ran over.
            if let Some((_, note)) = self.decisions.get_mut(&of.name)
                && told.insert(of.name.clone())
            {
                if let Err(why) = &of.kept
                    && self.stored.remove(&of.name)
                {
                    note.built_with.clear();
                    note.told.kept = Some(Err(why.clone()));
                    note.why = format!("the graph did not store the result: {why}");
                }
                super::miss::explain(note, of.changes);
                note.told.graph = Some(of.kept);
            }
            if let Some(deferred) = &mut self.resources.deferred {
                deferred.waits_with(&of.name, of.waiting);
            }
        }
        self.graph_here(judged);
    }

    /// Tells the graph which works this checkout used last: those that the run `judged`, and those
    /// whose passes it took over, from whichever run or worktree they come.
    pub(super) fn graph_here(&mut self, judged: Vec<Work>) {
        let matched = std::mem::take(&mut self.graph.matched).into_iter();
        let reused = matched.filter(|(target, _)| {
            let decided = self.decisions.get(target);
            decided.is_some_and(|(_, note)| note.state == VerdictState::Reused)
        });
        let mut works = judged;
        works.extend(reused.map(|(_, work)| work));
        if let Some(files) = &self.files
            && !works.is_empty()
            && let Some(beside) = self.graph_beside()
        {
            beside.here(Over::new(self.graph_root(), files), works);
        }
    }

    /// Tells the graph of a green that a worker left, once the services that it shared have ended.
    pub(super) fn graph_word(&self, waiting: Option<Vec<u8>>) {
        if let Some(waiting) = waiting
            && let Some(beside) = self.graph_beside()
        {
            beside.word(waiting);
        }
    }
}

/// Adds `line` to the file at `log`. Where not even that can be written, nobody is told: what the
/// graph does not answer runs.
fn say(log: &Path, line: &str) {
    let file = std::fs::File::options().append(true).create(true).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "{line}"));
}
