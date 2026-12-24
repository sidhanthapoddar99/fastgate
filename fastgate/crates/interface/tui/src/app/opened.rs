//! An opened run, or a cause whose run is no longer listed. It holds a copy of its record, so it
//! cannot vanish while a person reads it.

use super::log::LogState;
use crate::model::runs::{Silent, silent};
use crate::pages::{Copied, Page};
use fastgate_status::outcome;
use fastgate_status::{CommandFailure, CommandRun, FailureCause, TargetCost};
use std::path::PathBuf;

/// How many lines before a failure or a match the log shows: a third of the fewest rows it has.
pub(crate) const BEFORE: usize = 2;

#[derive(Debug)]
pub(crate) enum What {
    Run(Box<CommandRun>),
    Cause(Box<FailureCause>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    /// The time line and the log.
    Whole,
    LogOnly,
}

/// What a row of the table under the time line tells of, and the bars of the same thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    /// A place in `targets()`.
    Target(usize),
    /// The run on its own clock.
    Whole,
}

/// What is under the mouse in the picture of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Over {
    /// Of the time line and its table.
    Spot(Spot),
    /// Of the graph: a place of its picture, as it is drawn.
    Place(usize),
}

#[derive(Debug)]
pub(crate) struct Opened {
    /// The page it was opened from, which the way back leads to.
    pub(crate) from: Page,
    pub(crate) what: What,
    /// A place in `targets()`.
    pub(crate) target: usize,
    /// What the bar, the row or the node under the mouse tells of. It is marked as `Tab` would
    /// mark a target, but its log is not read, so a sweep of the mouse reads nothing.
    pub(crate) hovered: Option<Over>,
    /// The first row in view of the table under the time line, or of the graph, while the mouse
    /// is over them. `None`: they follow the chosen target.
    pub(crate) table_top: Option<usize>,
    pub(crate) pane: Pane,
    /// `v` was pressed, so in a window too short for the picture and the log, the picture is in view.
    pub(crate) pictured: bool,
    pub(crate) log: LogState,
    /// The first visible line of the log.
    pub(crate) top: usize,
    pub(crate) find: String,
    /// The first line that was in view before a restart, once the log is read.
    pub(crate) resumes: Option<usize>,
    /// The line of the current match.
    pub(crate) hit: Option<usize>,
    /// Which failure `f` is on.
    pub(crate) failure: Option<usize>,
    /// The failures of the run, or the one that a cause stands for.
    failures: Vec<CommandFailure>,
    /// The lines that hold `find`, kept so that drawing searches nothing.
    hits: Vec<usize>,
    /// The failure in view was looked for, and no line of the log names it.
    unnamed: bool,
}

pub(crate) struct OpenTarget<'a> {
    pub(crate) name: &'a str,
    pub(crate) log: Option<&'a str>,
    /// `None` for what failed before any target started, and for a cause on its own.
    pub(crate) cost: Option<&'a TargetCost>,
}

/// The targets of a run by start time, then what failed before it started.
pub(crate) fn targets_of(run: &CommandRun) -> Vec<OpenTarget<'_>> {
    let mut costs: Vec<&TargetCost> = run.targets.iter().collect();
    costs.sort_by_key(|c| (c.start_ms.is_none(), c.start_ms));
    let ran = costs.into_iter().map(|c| OpenTarget {
        name: &c.target,
        log: c.log.as_deref(),
        cost: Some(c),
    });
    let mut targets: Vec<OpenTarget<'_>> = ran.collect();
    for f in &run.failures {
        if !targets.iter().any(|t| t.name == f.target) {
            targets.push(OpenTarget {
                name: &f.target,
                log: f.log.as_deref(),
                cost: None,
            });
        }
    }
    targets
}

impl Opened {
    /// The failure in view again, else the whole run.
    pub(crate) fn rerun(&self) -> Copied {
        let failure = self.failures.get(self.failure.unwrap_or(0));
        match &self.what {
            What::Run(run) => Copied::run(run, failure.and_then(|f| f.rerun.clone())),
            What::Cause(cause) => Copied::cause(cause),
        }
    }

    /// The ID of the run in view. A cause whose run is gone has none.
    pub(crate) fn run_id(&self) -> Option<&str> {
        match &self.what {
            What::Run(run) => run.short_id.as_deref(),
            What::Cause(_) => None,
        }
    }

    /// The version of fastgate the run in view ran with.
    pub(crate) fn fastgate(&self) -> Option<&str> {
        match &self.what {
            What::Run(run) => Some(&run.fastgate),
            What::Cause(_) => None,
        }
    }

    /// Opens at this target, else at the first one that failed, else at the first. Its log is
    /// not asked for yet.
    pub(crate) fn new(what: What, target: Option<&str>) -> Self {
        let failures = match &what {
            What::Run(run) => run.failures.clone(),
            What::Cause(cause) => vec![as_failure(cause)],
        };
        let mut opened = Self {
            from: Page::Runs,
            what,
            target: 0,
            hovered: None,
            table_top: None,
            pane: Pane::Whole,
            pictured: false,
            log: LogState::Missing("This target kept no log.".into()),
            top: 0,
            find: String::new(),
            resumes: None,
            hit: None,
            failure: None,
            failures,
            hits: Vec::new(),
            unnamed: false,
        };
        let targets = opened.targets();
        let named = |t: &OpenTarget<'_>| Some(t.name) == target;
        let failed = |t: &OpenTarget<'_>| {
            t.cost.is_none_or(|c| c.status != outcome::PASSED)
                && opened.failures.iter().any(|f| f.target == t.name)
        };
        opened.target = targets
            .iter()
            .position(named)
            .or_else(|| targets.iter().position(failed))
            .unwrap_or(0);
        opened
    }

    /// By start time, the order of the time line and of `Tab`. Those without one stand last.
    pub(crate) fn targets(&self) -> Vec<OpenTarget<'_>> {
        match &self.what {
            What::Cause(cause) => vec![OpenTarget {
                name: &cause.target,
                log: cause.log.as_deref(),
                cost: None,
            }],
            What::Run(run) => targets_of(run),
        }
    }

    /// What the time line and its table mark: what is under the mouse, else the chosen target.
    pub(crate) fn shown(&self) -> Spot {
        match self.hovered {
            Some(Over::Spot(spot)) => spot,
            _ => Spot::Target(self.target),
        }
    }

    /// The current target's failures.
    pub(crate) fn failures(&self) -> Vec<&CommandFailure> {
        let targets = self.targets();
        let Some(target) = targets.get(self.target) else {
            return Vec::new();
        };
        if target.cost.is_some_and(|c| c.status == outcome::PASSED) {
            return Vec::new();
        }
        let of = |f: &&CommandFailure| f.target == target.name;
        self.failures.iter().filter(of).collect()
    }

    /// Whether no line of the log names the failure in view.
    pub(crate) fn unnamed(&self) -> bool {
        self.unnamed
    }

    /// Why a target has no log, or the run no target.
    fn no_log(&self, target: bool) -> String {
        let run = match &self.what {
            What::Run(run) => Some(run),
            What::Cause(_) => None,
        };
        match run.and_then(|run| silent(run)) {
            Some(Silent::BeforeWork) => "It was stopped before it had a log.",
            Some(_) => "It was stopped before it could say where its log is.",
            None if target => "This target kept no log.",
            None if run.is_some_and(|run| !run.reused.is_empty()) => {
                "Every target was reused, so there is no new log."
            }
            None => "This run started no target, so it has no log.",
        }
        .into()
    }

    /// The current target's log, or why there is none to read.
    pub(crate) fn log_path(&self) -> Result<PathBuf, String> {
        let targets = self.targets();
        let Some(target) = targets.get(self.target) else {
            return Err(self.no_log(false));
        };
        // A failure can name the log when the target's own record does not.
        let of_failure = || {
            let mut of = self.failures.iter().filter(|f| f.target == target.name);
            of.find_map(|f| f.log.as_deref())
        };
        target
            .log
            .or_else(of_failure)
            .map(PathBuf::from)
            .ok_or_else(|| self.no_log(true))
    }

    /// The target this many places on, round the end.
    pub(crate) fn turn(&mut self, by: i8) {
        let count = self.targets().len().max(1);
        self.choose(step(self.target, by, count));
    }

    /// Another target. Its log is another one, so the place in the old one and the match are
    /// gone.
    pub(crate) fn choose(&mut self, target: usize) {
        self.target = target;
        (self.hovered, self.table_top) = (None, None);
        self.top = 0;
        (self.hit, self.failure, self.unnamed) = (None, None, false);
        self.hits.clear();
    }

    /// Shows the next or the previous failure, or says why not. The first press shows the first.
    pub(crate) fn show_failure(&mut self, by: i8) -> Result<(), &'static str> {
        let count = self.failures().len();
        if count == 0 {
            return Err("This target has no failure.");
        }
        let top = self.top;
        self.show(match self.failure {
            Some(at) => step(at, by, count),
            None if by < 0 => count - 1,
            None => 0,
        })?;
        if count == 1 && self.top == top {
            return Err("This is the target's only failure.");
        }
        Ok(())
    }

    /// The log came: shows the first match of a search that is on, else the failure it was
    /// opened for, else the first one.
    pub(crate) fn land(&mut self) {
        self.find_from_top();
        if self.hit.is_none() && !self.failures().is_empty() {
            // Without a line for it the log stays at its top, and `f` says why.
            let _ = self.show(self.failure.unwrap_or(0));
        }
        if let Some(line) = self.resumes.take() {
            self.top = line;
        }
    }

    fn show(&mut self, at: usize) -> Result<(), &'static str> {
        let LogState::Read(log) = &self.log else {
            return Err("There is no log to show the failure in.");
        };
        let line = self.failures().get(at).and_then(|f| log.failure_at(f));
        let whole = log.end_of().is_none();
        (self.failure, self.unnamed) = (Some(at), line.is_none());
        match line {
            Some(line) => {
                self.top = line.saturating_sub(BEFORE);
                Ok(())
            }
            None if whole => {
                Err("The log has no line that names this failure. Its cause is above.")
            }
            None => Err("This failure is not in the last 4 MB of its log. Its cause is above."),
        }
    }

    /// Goes to the first match at or after the top line, as the text is typed. With no match
    /// the log stays where it is.
    pub(crate) fn find_from_top(&mut self) {
        let read = self.log.read();
        self.hits = read.map_or_else(Vec::new, |log| log.find(&self.find));
        let after = self.hits.iter().copied().find(|at| *at >= self.top);
        self.hit = after.or(self.hits.first().copied());
        if let Some(hit) = self.hit {
            self.top = hit.saturating_sub(BEFORE);
        }
    }

    /// Goes to the next or the previous match. `true`: it went round the end.
    pub(crate) fn show_match(&mut self, by: i8) -> Option<bool> {
        let hits = &self.hits;
        let at = self.hit.and_then(|hit| hits.iter().position(|h| *h == hit));
        let next = match at {
            Some(at) => step(at, by, hits.len()),
            None => 0,
        };
        let line = *hits.get(next)?;
        self.hit = Some(line);
        self.top = line.saturating_sub(BEFORE);
        Some(at.is_some_and(|at| if by > 0 { next <= at } else { next >= at }))
    }

    /// Every line of the log that holds the text.
    pub(crate) fn hits(&self) -> &[usize] {
        &self.hits
    }

    pub(crate) fn clear_find(&mut self) {
        self.find.clear();
        self.hits.clear();
        self.hit = None;
    }
}

/// `at` moved by one place of `count`, round the end.
fn step(at: usize, by: i8, count: usize) -> usize {
    match by {
        ..0 => (at + count - 1) % count,
        _ => (at + 1) % count,
    }
}

/// A cause as the failure that its newest run met.
fn as_failure(cause: &FailureCause) -> CommandFailure {
    CommandFailure {
        target: cause.target.clone(),
        case_id: cause.cases.first().cloned(),
        status: outcome::FAILED.into(),
        why: None,
        location: cause.location.clone(),
        cause: cause.cause.clone(),
        same_cause: cause.case_count.saturating_sub(1),
        same_cases: cause.cases.iter().skip(1).cloned().collect(),
        rerun: cause.rerun.clone(),
        log: cause.log.clone(),
    }
}
