//! What a run tells the run graph of its project, beside the passes, when the machine keeps one. The
//! passes alone decide what runs, and no trouble with the graph reaches the run.
//!
//! A row holds only what the run knew anyway: no file is read or hashed for it. Where one of its
//! fields is not known, there is no row, and the note of the target says why.

mod compared;

pub(super) use compared::Passes;

use super::containers::is_image;
use super::{Choice, Pending, Run, compiled::Extras, proof::Proved};
use crate::CaseResult;
use crate::session::TargetReport;
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_base::env::LEASE_ENV;
use fastgate_cache::graph::{
    Asked, Beside, Built, End, Facts, Folder, Found, Origin, Over, PassSide, Reply, Row, RunFact,
    RunNumbers, Scope, Things, Work,
};
use fastgate_cache::ordinary::{CaseNames, VerdictKey, VerdictState};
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
    /// `None` once the machine is known to keep none.
    beside: OnceLock<Option<Beside>>,
    /// What the run has proved so far. It is written in one go at the end.
    rows: Vec<Row>,
    /// The checkout, resolved once.
    root: OnceLock<PathBuf>,
    /// The targets that the graph was asked about, with what the passes did.
    asked: BTreeMap<String, compared::Side>,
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
            beside: OnceLock::new(),
            rows: Vec::new(),
            root: OnceLock::new(),
            asked: BTreeMap::new(),
            ends: compared::Ends::default(),
            matched: BTreeMap::new(),
            era: OnceCell::new(),
            leaves_misses: false,
        }
    }
}

impl Choice {
    /// The number of all that had ended passes of the target by the look, for a result in the graph.
    fn marks_in(&self, era: Option<&str>) -> Option<u64> {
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
    fn graph_beside(&self) -> Option<&Beside> {
        if self.audit || self.selecting {
            return None;
        }
        self.graph.beside.get_or_init(|| self.open_graph()).as_ref()
    }

    fn open_graph(&self) -> Option<Beside> {
        let (home, project) = (self.graph.home.clone(), self.graph.project.clone());
        if run_graph(home.root()) == RunGraph::Off {
            return None;
        }
        let common_git_dir = self.common_git_dir.clone();
        let prefix = self.place.repo.prefix.clone();
        // Below a gate its worker is lost with the gate's own share, whose name each process has.
        let holder = std::env::var(LEASE_ENV);
        let numbers = RunNumbers::new(
            self.invocation,
            holder.as_deref().unwrap_or(self.invocation),
        );
        let redactor = self.redactor().clone();
        let opens = move |of| {
            let place = Place {
                project: &project,
                common_git_dir: &common_git_dir,
                prefix: &prefix,
            };
            // One that is there counts as used, also when a run only asks it.
            if of == Folder::IfThere && !place.folder(&home).is_dir() {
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
        Beside::new(Box::new(opens), Box::new(move |line| say(&log, line)))
    }

    fn graph_root(&self) -> &Path {
        let root = &self.loaded.root;
        let real = || fastgate_base::path::canonical(root).unwrap_or_else(|_| root.clone());
        self.graph.root.get_or_init(real)
    }

    /// Leaves each target that this process does not reuse to the one that decides it again.
    pub(super) fn graph_leaves_misses(&mut self) {
        self.graph.leaves_misses = true;
    }

    /// Whether `target` is a check that a tool makes.
    fn is_check(&self, target: &str) -> bool {
        self.checked.contains_key(target)
    }

    /// The key that holds the work of `target`: that of a check is its own, and that of a target is
    /// the one that a failure is remembered under, which names neither a filter nor a build.
    fn work_key<'c>(&self, target: &str, choice: &'c Choice) -> &'c VerdictKey {
        match self.is_check(target) {
            true => &choice.key,
            false => &choice.failed,
        }
    }

    pub(super) fn graph_work(&self, target: &str, choice: &Choice) -> Work {
        let key = self.work_key(target, choice);
        let check = self.is_check(target);
        self.store.graph_work(check, key, &choice.failed)
    }

    /// Says that `target` is about to run, when it was looked up. The key of one that always runs
    /// names no file, so there is no work to speak of.
    pub(super) fn graph_start(&self, target: &str) {
        if let Some(pending) = self.pending.get(target)
            && !self.always_runs(target)
            && let Some(beside) = self.graph_beside()
        {
            beside.start(&self.graph_work(target, &pending.choice));
        }
    }

    /// What tells the graph of a failure of `target` while it still runs.
    pub(crate) fn tells_red(&self, target: &str) -> Option<TellsRed> {
        let pending = self.pending.get(target)?;
        if self.always_runs(target) {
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

    /// Keeps the row of `target`, whose files stood still while it ran and whose build read
    /// `extras`. `proved` is the pass that its report proves.
    pub(super) fn graph_row(
        &mut self,
        target: &TargetReport,
        pending: &Pending,
        (extras, proved): (Option<&Extras>, Option<&Proved>),
    ) {
        if target.reused.is_some() || self.graph_beside().is_none() {
            return;
        }
        let row = self.row(target, pending, (extras, proved));
        match row {
            Ok(row) => self.graph.rows.push(row),
            Err(why) => self.graph_lacks(&target.name, why),
        }
    }

    fn row(
        &self,
        target: &TargetReport,
        pending: &Pending,
        (extras, proved): (Option<&Extras>, Option<&Proved>),
    ) -> Result<Row, &'static str> {
        let name = target.name.as_str();
        if self.always_runs(name) {
            return Err("nothing vouches for what the target reads");
        }
        let (end, found, complete) = match proved {
            Some(proved) => self.found_green(name, proved),
            None if !self.names_all(target, pending) => {
                return Err("its report does not name all that it rests on");
            }
            None => match self.coverage.get(name) {
                Some(over) => (End::Red, Things::covered(&over.covered), true),
                None => found_red(target)?,
            },
        };
        let choice = &pending.choice;
        let key = self.work_key(name, choice);
        let root = &self.loaded.root;
        let facts = self.graph_facts(pending);
        let inputs = pending.before.inputs().stamps();
        let held = Things::held(root, key, (inputs, &self.configs), &facts);
        let found = found.and_programs(target.binaries.iter().map(|program| &program.id));
        let told = self.decisions.get(name).map(|(_, note)| &note.told);
        let numbers = told.map(|told| (told.work, told.evidence));
        let (work, evidence) = numbers.unwrap_or_default();
        let origin = Origin {
            run: self.run_id.to_owned(),
            work,
            evidence,
            marks: choice.marks_in(self.store.era_at_first()),
        };
        let built = built(target, choice);
        let pass = compared::key_of(&built, (&choice.key, choice.grouped.as_ref()));
        let pass = PassSide::new(pass, key);
        let row = Row::new(
            (self.graph_work(name, choice), key),
            end,
            (self.asked(name), built),
            (held, found, complete),
            origin,
        );
        let files = Over::new(self.graph_root(), &pending.before.files);
        let row = row.with_facts(facts).over(files);
        let row = match proved {
            Some(_) => row.with_pass(pass),
            None => row,
        };
        // A failure counts at once. A green may rest on a service that breaks before its end.
        let row = match end == End::Green && self.borrows(name) {
            true => row.waits(),
            false => row,
        };
        let read = extras.into_iter().flat_map(|extras| &extras.stamps);
        Ok(row.rests_on(root, read, &pending.observed))
    }

    /// What the look before the run found that no file holds. The value of an image is its ID, and
    /// of every other fact only what stands for it goes into the graph.
    fn graph_facts(&self, pending: &Pending) -> Facts {
        let all = pending.before.facts();
        let resources = all.iter().map(|(name, _)| self.resource_of(name));
        let resources: Vec<_> = resources.collect();
        let known = all.iter().zip(&resources).map(|((name, value), of)| {
            let known = match of {
                Some(of) => RunFact::Resource {
                    key: value,
                    identity: of.identity,
                    settings: &of.settings,
                    shared: of.shared,
                },
                None if is_image(name) => RunFact::Open(value),
                None => RunFact::Private(value),
            };
            (name.as_str(), known)
        });
        self.store.graph_facts(&self.loaded.root, known)
    }

    fn found_green(&self, target: &str, proved: &Proved) -> (End, Things, bool) {
        if let Some(over) = self.coverage.get(target) {
            return (End::Green, Things::covered(&over.covered), true);
        }
        let (names, counts) = (&proved.names, &proved.pass.counts);
        let complete =
            names.passed.len() == counts.passed.get() && names.skipped.len() == counts.skipped;
        (End::Green, Things::cases(names), complete)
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
        let judged: Vec<Work> = rows.iter().map(|row| row.work().clone()).collect();
        let Some(Some(beside)) = self.graph.beside.get() else {
            return;
        };
        let rows = rows.into_iter().map(|row| match replies.get(row.target()) {
            Some(Reply::Proved(proved)) => row.beside(proved),
            _ => row,
        });
        let mut written = beside.finish(rows.collect());
        let others = compared::others(&mut written);
        for of in written {
            if let Some((_, note)) = self.decisions.get_mut(&of.name) {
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

/// What a target found that proved no pass, although its report names all that it rests on.
fn found_red(target: &TargetReport) -> Result<(End, Things, bool), &'static str> {
    let end = match target.status {
        TargetStatus::Failed => End::Red,
        _ if target.cases.iter().any(|case| tried_again(&case.result)) => End::Flaky,
        _ => return Err("its report proves no pass and no failure"),
    };
    let of = |status| {
        let cases = target
            .cases
            .iter()
            .filter(move |case| case.status == status);
        cases.map(|case| &case.result.id.0)
    };
    let names = CaseNames {
        passed: of(CaseStatus::Passed).cloned().collect(),
        skipped: target.skipped_cases.iter().map(|id| id.0.clone()).collect(),
    };
    let judged = of(CaseStatus::Failed).count() + names.passed.len();
    let complete = judged == target.cases.len() && names.skipped.len() == target.skipped;
    let found = Things::cases(&names).and_failed(of(CaseStatus::Failed));
    Ok((end, found, complete))
}

/// Whether the runner said that `case` failed before its last try.
fn tried_again(case: &CaseResult) -> bool {
    !case.earlier.is_empty() || case.retries.is_some_and(|retries| retries > 0)
}

/// How the tests of `target` were really built. The part of the key that names the group's members
/// and features stands for them.
fn built(target: &TargetReport, choice: &Choice) -> Built {
    match target.build_mode {
        None => Built::OneWay,
        Some("group") => group_of(choice.grouped.as_ref().unwrap_or(&choice.key)),
        Some(_) => Built::Alone,
    }
}

/// The build with the group that `key` names.
pub(super) fn group_of(key: &VerdictKey) -> Built {
    let action = key.parts.get("action").cloned();
    Built::Group(action.unwrap_or_default().into_bytes())
}

/// Adds `line` to the file at `log`. Where not even that can be written, nobody is told, because the
/// graph decides nothing.
fn say(log: &Path, line: &str) {
    let file = std::fs::File::options().append(true).create(true).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "{line}"));
}
