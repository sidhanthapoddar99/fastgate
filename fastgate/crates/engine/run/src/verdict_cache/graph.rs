//! What a run tells the run graph of its project, beside the passes, when the machine keeps one. The
//! passes alone decide what runs, unless the machine lets the graph do it. No trouble with the graph
//! reaches the run: where it decides, the run starts what it does not answer.
//!
//! A row holds only what the run knew anyway: no file is read or hashed for it. Where one of its
//! fields is not known, there is no row, and the note of the target says why.

mod compared;
mod decides;
mod rows;

pub(super) use compared::Passes;
pub(super) use decides::ByGraph;
pub(super) use rows::group_of;

use super::{Choice, Run};
use crate::session::TargetReport;
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_base::env::LEASE_ENV;
use fastgate_cache::graph::{
    Asked, Beside, Folder, Found, Over, ReadFiles, Reply, Row, RunNumbers, Scope, Work,
};
use fastgate_cache::ordinary::{VerdictKey, VerdictState};
use fastgate_store::run_graphs::Place;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{RunKind, keys::global::RunGraph, run_graph};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The file in a run's folder that says what went wrong with the graph.
const LOG: &str = "run-graph.log";

/// The graph of one run, which is opened when it decides its first target.
pub(super) struct Graph<'a> {
    home: &'a Home,
    project: &'a ProjectId,
    /// What the machine lets the graph do.
    rule: OnceCell<RunGraph>,
    /// `None` once the machine is known to keep none.
    beside: OnceLock<Option<Beside>>,
    /// What the run has proved so far. It is written in one go at the end.
    pub(super) rows: Vec<Row>,
    /// The checkout, resolved once.
    root: OnceLock<PathBuf>,
    /// The targets that the graph was asked about, with what the passes did.
    asked: BTreeMap<String, compared::Side>,
    /// What the graph said of each target that it decided.
    replied: BTreeMap<String, Reply>,
    pub(super) read: std::sync::Arc<ReadFiles>,
    ends: compared::Ends,
    /// The work of each target that a pass matches.
    matched: BTreeMap<String, Work>,
    /// The era of the store when this run last began to decide, once a question needs it.
    era: OnceCell<Option<String>>,
    /// Whether another process decides again what this one does not reuse, and asks for it.
    leaves_misses: bool,
}

impl<'a> Graph<'a> {
    pub(super) fn new(home: &'a Home, project: &'a ProjectId) -> Self {
        Self {
            home,
            project,
            rule: OnceCell::new(),
            beside: OnceLock::new(),
            rows: Vec::new(),
            root: OnceLock::new(),
            asked: BTreeMap::new(),
            replied: BTreeMap::new(),
            read: std::sync::Arc::default(),
            ends: compared::Ends::default(),
            matched: BTreeMap::new(),
            era: OnceCell::new(),
            leaves_misses: false,
        }
    }

    fn rule(&self) -> RunGraph {
        *self.rule.get_or_init(|| run_graph(self.home.root()))
    }
}

impl Choice {
    /// The number of all that had ended passes of the target by the look, for a result in the graph.
    pub(super) fn marks_in(&self, era: Option<&str>) -> Option<u64> {
        self.key.marks_in(era, self.taken_back.as_deref())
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
        if self.audit || (self.selecting && self.graph.rule() != RunGraph::Decide) {
            return None;
        }
        self.graph.beside.get_or_init(|| self.open_graph()).as_ref()
    }

    fn open_graph(&self) -> Option<Beside> {
        let open = match self.graph.rule() {
            RunGraph::Off => return None,
            RunGraph::Beside => Beside::new,
            RunGraph::Decide => Beside::deciding,
        };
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
        open(Box::new(opens), Box::new(move |line| say(&log, line)))
    }

    pub(super) fn graph_root(&self) -> &Path {
        let root = &self.loaded.root;
        let real = || fastgate_base::path::canonical(root).unwrap_or_else(|_| root.clone());
        self.graph.root.get_or_init(real)
    }

    pub(super) fn graph_era(&self) -> Option<&str> {
        self.graph.era.get_or_init(|| self.store.era()).as_deref()
    }

    /// Leaves each target that this process does not reuse to the one that decides it again.
    pub(super) fn graph_leaves_misses(&mut self) {
        self.graph.leaves_misses = true;
    }

    /// Whether `target` is a check that a tool makes.
    fn is_check(&self, target: &str) -> bool {
        self.checked.contains_key(target)
    }

    /// The key that holds the work of `target`: that of a check or a target that always runs is its
    /// own, and that of any other target is the one that a failure is remembered under, which names
    /// neither a filter nor a build.
    fn work_key<'c>(&self, target: &str, choice: &'c Choice) -> &'c VerdictKey {
        match self.is_check(target) || self.always_runs(target) {
            true => &choice.key,
            false => &choice.failed,
        }
    }

    pub(super) fn graph_work(&self, target: &str, choice: &Choice) -> Work {
        let key = self.work_key(target, choice);
        let check = self.is_check(target);
        self.store.graph_work(check, key, &choice.failed)
    }

    /// Says that `target` is about to run, when it was looked up and may leave a result in the graph.
    pub(super) fn graph_start(&self, target: &str) {
        if let Some(pending) = self.pending.get(target)
            && (!self.always_runs(target) || self.always != super::Always::Runs)
            && let Some(beside) = self.graph_beside()
        {
            beside.start(&self.graph_work(target, &pending.choice));
        }
    }

    /// What tells the graph of a failure of `target` while it still runs.
    pub(crate) fn tells_red(&self, target: &str) -> Option<TellsRed> {
        let pending = self.pending.get(target)?;
        if self.always_runs(target) && self.always == super::Always::Runs {
            return None;
        }
        let scope = self
            .store
            .graph_scope(self.is_check(target), &pending.choice.failed);
        Some(TellsRed(self.graph_beside()?.clone(), scope))
    }

    /// Says that `target` failed over the files that the key `failed` holds.
    pub(super) fn graph_red(&self, target: &str, failed: &VerdictKey) {
        if let Some(beside) = self.graph_beside() {
            beside.red(&self.store.graph_scope(self.is_check(target), failed));
        }
    }

    /// Takes back every result of `target`.
    pub(super) fn graph_withdraw(&self, target: &str) {
        if let Some(beside) = self.graph_beside() {
            beside.withdraw(self.is_check(target), target);
        }
    }

    /// What this run asks of `target`. Entries that skip a case until a day are in its work. A person
    /// types a filter, which can hold a secret, so only what stands for it goes into the graph.
    fn asked(&self, target: &str) -> Asked {
        let filter = self.filters.key(target);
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

    /// Keeps which of `ended` are red. Those of `stood_still` are so over the files of their look.
    pub(super) fn graph_ended(&mut self, ended: &[&TargetReport], stood_still: BTreeSet<String>) {
        let failed = |target: &TargetReport| {
            let mut cases = target.cases.iter();
            target.status == TargetStatus::Failed || cases.any(|c| c.status == CaseStatus::Failed)
        };
        let red = ended.iter().filter(|target| failed(target));
        self.graph.ends = compared::Ends {
            red: red.map(|target| target.name.clone()).collect(),
            stood_still,
        };
    }

    /// Compares what the graph would have done with what the run did, writes the rows and ends every
    /// start that has none. Only a run that asked or told the graph something has it open.
    pub(super) fn graph_finish(&mut self) {
        let replies = self.graph_replies();
        let rows = std::mem::take(&mut self.graph.rows);
        let judged: Vec<Work> = rows
            .iter()
            .filter(|row| !row.is_program())
            .map(|row| row.work().clone())
            .collect();
        let Some(Some(beside)) = self.graph.beside.get() else {
            return;
        };
        let program_names: std::collections::HashSet<String> = rows
            .iter()
            .filter(|row| row.is_program())
            .map(|row| row.target().to_owned())
            .collect();
        let rows = rows.into_iter().map(|row| {
            if row.is_program() {
                return row;
            }
            match replies.get(row.target()) {
                Some(Reply::Proved(proved)) => row.beside(proved),
                _ => row,
            }
        });
        let mut written = beside.finish(rows.collect());
        // Drop program rows before comparing target outcomes or updating target decisions.
        written.retain(|entry| !program_names.contains(&entry.name));
        let others = compared::others(&mut written);
        let mut told = BTreeSet::new();
        for of in written {
            // The first row of a target is that of the files it ran over.
            if let Some((_, note)) = self.decisions.get_mut(&of.name)
                && told.insert(of.name.clone())
            {
                note.told.graph = Some(of.kept);
            }
            if let Some(deferred) = &mut self.resources.deferred {
                deferred.waits_with(&of.name, of.waiting);
            }
        }
        self.graph_here(judged);
        self.graph_compare(replies, &others);
    }

    /// Tells the graph which works this checkout used last: those that the run `judged`, and those
    /// whose passes it took over, from whichever run or worktree they come.
    fn graph_here(&mut self, judged: Vec<Work>) {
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

    /// Compares for the targets that this process reused, which is all it does.
    pub(super) fn graph_compare_reused(&mut self) {
        let replies = self.graph_replies();
        self.graph_here(Vec::new());
        self.graph_compare(replies, &BTreeMap::new());
    }
}

/// Adds `line` to the file at `log`. Where not even that can be written, nobody is told: what the
/// graph does not answer runs.
fn say(log: &Path, line: &str) {
    let file = std::fs::File::options().append(true).create(true).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "{line}"));
}
