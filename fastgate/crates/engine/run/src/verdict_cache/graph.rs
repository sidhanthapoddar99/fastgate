//! What a run tells the run graph of its project, beside the passes, when the machine keeps one. The
//! passes alone decide what runs, and no trouble with the graph reaches the run.
//!
//! A row holds only what the run knew anyway: no file is read or hashed for it. Where one of its
//! fields is not known, there is no row, and the note of the target says why.

use super::{Choice, Pending, Run, compiled::Extras, proof::Proved};
use crate::CaseResult;
use crate::session::TargetReport;
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_cache::graph::{
    Asked, Beside, Built, End, Origin, Row, Scope, Things, Work, run_number,
};
use fastgate_cache::ordinary::{CaseNames, VerdictKey};
use fastgate_store::run_graphs::Place;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{RunKind, keys::global::RunGraph, run_graph};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

/// The file in a run's folder that says what went wrong with the graph.
const LOG: &str = "run-graph.log";

/// The graph of one run, which is opened when the first target starts.
pub(super) struct Graph<'a> {
    home: &'a Home,
    project: &'a ProjectId,
    /// `None` once the machine is known to keep none.
    beside: OnceLock<Option<Beside>>,
    /// What the run has proved so far. It is written in one go at the end.
    rows: Vec<Row>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(home: &'a Home, project: &'a ProjectId) -> Self {
        Self {
            home,
            project,
            beside: OnceLock::new(),
            rows: Vec::new(),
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
    fn beside(&self) -> Option<&Beside> {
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
        let run = run_number(self.invocation);
        let opens = move || {
            let place = Place {
                project: &project,
                common_git_dir: &common_git_dir,
                prefix: &prefix,
            };
            let folder = place.make(&home).map_err(|why| why.to_string())?;
            Ok((folder, run))
        };
        let log = self.dir.path().join(LOG);
        Beside::new(Box::new(opens), Box::new(move |line| say(&log, line)))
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
            && let Some(beside) = self.beside()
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
        Some(TellsRed(self.beside()?.clone(), scope))
    }

    /// Says that `target` failed over the files that the key `failed` holds.
    pub(super) fn graph_red(&self, target: &str, failed: &VerdictKey) {
        if let Some(beside) = self.beside() {
            beside.red(&self.store.graph_scope(self.is_check(target), failed));
        }
    }

    /// Takes back every result of `target`.
    pub(super) fn graph_withdraw(&self, target: &str) {
        if let Some(beside) = self.beside() {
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
        if target.reused.is_some() || self.beside().is_none() {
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
        if self.borrows(name) {
            return Err("it awaits the end of a service that it shares");
        }
        let (end, found, complete) = match proved {
            Some(proved) => self.found_green(name, proved),
            None if !self.names_all(target, pending) => {
                return Err("its report does not name all that it rests on");
            }
            None => found_red(target)?,
        };
        let choice = &pending.choice;
        let key = self.work_key(name, choice);
        let root = &self.loaded.root;
        let held = Things::held(root, key, pending.before.inputs().stamps(), &self.configs);
        let told = self.decisions.get(name).map(|(_, note)| &note.told);
        let origin = Origin {
            run: self.run_id.to_owned(),
            work: told.and_then(|told| told.work),
            evidence: told.and_then(|told| told.evidence),
        };
        let row = Row::new(
            (self.graph_work(name, choice), key),
            end,
            (self.asked(name), built(target, choice)),
            (held, found, complete),
            origin,
        );
        let read = extras.into_iter().flat_map(|extras| &extras.stamps);
        Ok(row.rests_on(root, read, &pending.observed))
    }

    fn found_green(&self, target: &str, proved: &Proved) -> (End, Things, bool) {
        if let Some(clean) = self.clean.get(target) {
            return (End::Green, Things::covered(&clean.covered), true);
        }
        let (names, counts) = (&proved.names, &proved.pass.counts);
        let complete =
            names.passed.len() == counts.passed.get() && names.skipped.len() == counts.skipped;
        (End::Green, Things::cases(names), complete)
    }

    /// What this run asks of `target`. Entries that skip a case until a day are in its work.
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
        let words = serde_json::to_vec(&(part, String::from_utf8_lossy(&filter)));
        Asked::Some(words.expect("lists of text are JSON"))
    }

    /// Keeps `why` the graph gets no row of `target`, unless an earlier reason stands.
    pub(super) fn graph_lacks(&mut self, target: &str, why: &str) {
        if self.beside().is_none() || self.graph.rows.iter().any(|row| row.is_of(target)) {
            return;
        }
        if let Some((_, note)) = self.decisions.get_mut(target) {
            note.told.graph.get_or_insert_with(|| Err(why.to_owned()));
        }
    }

    /// Writes the rows and ends every start that has none. Only a run that told the graph something
    /// has it open.
    pub(super) fn graph_finish(&mut self) {
        let rows = std::mem::take(&mut self.graph.rows);
        let Some(Some(beside)) = self.graph.beside.get() else {
            return;
        };
        for (target, written) in beside.finish(rows) {
            if let Some((_, note)) = self.decisions.get_mut(&target) {
                note.told.graph = Some(written);
            }
        }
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
        Some("group") => {
            let key = choice.grouped.as_ref().unwrap_or(&choice.key);
            let action = key.parts.get("action");
            Built::Group(action.cloned().unwrap_or_default().into_bytes())
        }
        Some(_) => Built::Alone,
    }
}

/// Adds `line` to the file at `log`. Where not even that can be written, nobody is told, because the
/// graph decides nothing.
fn say(log: &Path, line: &str) {
    let file = std::fs::File::options().append(true).create(true).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "{line}"));
}
