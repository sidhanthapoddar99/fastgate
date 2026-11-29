//! The runner contract every language plugs into: what a runner can do, how it builds, lists and
//! runs cases, and where its results go. Selection, budgets, timings and reports read only these
//! types, so a new language is one runner, not a new tool.

use crate::case::{CaseId, CaseResult};
use crate::process::Launcher;
use fast_gate_config::Run;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

/// What a runner's list step names, because tools list at different grains: nextest lists every
/// case, bun lists files, Go lists top-level tests, and a plain command is one case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Grain {
    Case,
    File,
    TopLevel,
    Whole,
}

/// How a runner gives each case its own database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DatabaseMode {
    /// The runner cannot give a case a database.
    None,
    /// Each case runs through a wrapper, such as nextest's wrapper scripts and `wrap-db`.
    Wrapper,
}

/// What a runner can do, stated once so the run never assumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub grain: Grain,
    /// The runner stops one case at a time limit itself. Without it, fast-gate kills the whole
    /// process tree as the backstop.
    pub per_case_timeout: bool,
    pub database: DatabaseMode,
    /// The runner can run a chosen subset of its cases.
    pub filter: bool,
}

/// What a runner reads about the target it runs.
pub struct RunCtx<'a> {
    /// The project root, the base of every path in the config.
    pub root: &'a Path,
    pub target: &'a str,
    pub run: &'a Run,
    /// This target's folder for this run: its log, its report and any tool config.
    pub dir: &'a Path,
    /// How many test processes may run at once, from the run's share of the machine.
    pub width: u32,
    /// Cases to start first, highest priority first, from the timing history.
    pub priorities: &'a [(CaseId, i32)],
    /// Starts every child under the target's guard, scope, variables and log.
    pub launcher: &'a Launcher,
}

impl RunCtx<'_> {
    /// The hard cap of one case: three times its budget, never past the target's timeout, and the
    /// timeout itself with no budget, so no case runs without a limit.
    pub fn case_cap(&self) -> Option<Duration> {
        Some(
            self.run
                .budget
                .map_or(self.run.timeout, |b| (b * 3).min(self.run.timeout)),
        )
    }

    /// The outer limit of any one process the target starts, whatever runs inside it.
    pub fn target_cap(&self) -> Option<Duration> {
        Some(self.run.timeout)
    }
}

/// The cases a runner offers, at its grain, in its own order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    pub cases: Vec<CaseId>,
}

/// Which cases of a target a run keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    /// The cases whose own name, without its group such as a test program, holds this text.
    Holds(String),
    /// The one case with this whole ID.
    Case(CaseId),
}

impl Filter {
    /// One rule for every runner, so the cases fast-gate expects are the cases the runner was
    /// asked for.
    pub fn matches(&self, id: &CaseId) -> bool {
        match self {
            Self::Holds(text) => id.name().contains(text.as_str()),
            Self::Case(c) => c == id,
        }
    }

    /// The text as given on the command line.
    pub fn text(&self) -> &str {
        match self {
            Self::Holds(text) => text,
            Self::Case(c) => &c.0,
        }
    }

    /// The command-line flag that gives this filter.
    pub fn flag(&self) -> &'static str {
        match self {
            Self::Holds(_) => "--filter",
            Self::Case(_) => "--case",
        }
    }
}

/// Where results go as each case ends, so a killed run keeps what finished and progress is live.
pub trait ResultSink {
    fn case(&mut self, result: CaseResult);
}

/// How a runner's run step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    /// The runner's exit status; `None` when it was killed by a signal.
    pub exit: Option<i32>,
    /// Whether fast-gate killed the process tree at its time cap.
    pub killed: bool,
    /// The final per-case report, read after the runner ended, when the runner writes one. The
    /// streamed results give progress; this is the record that is judged.
    pub report: Option<Vec<CaseResult>>,
    /// The runner ended in a way that is no test result, such as a setup error, or a signal it
    /// did not get from fast-gate, so a failed case beside it does not explain it.
    pub crashed: bool,
    /// Why the report the runner wrote could not be read. The cases are then judged from what
    /// the runner streamed, so every listed case with no streamed result stays outstanding.
    pub unreadable: Option<String>,
}

/// What a runner's one call left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executed {
    /// Every case the target selects, at the runner's grain, before the name filter.
    pub inventory: Inventory,
    pub end: RunEnd,
    /// The runner's tool and version, when it has one.
    pub tool: Option<String>,
    /// Things the target's output should say that do not change its verdict.
    pub warnings: Vec<fast_gate_diag::Diagnostic>,
}

/// A language's runner.
pub trait Runner {
    fn capabilities(&self) -> Capabilities;

    /// Builds, lists and runs the target's cases in one child of the target's launcher, so a
    /// guard's fixed cost is paid once per target, and sends each result to `sink` as it ends.
    /// With a filter, it runs only the cases [`Filter::matches`] takes, and none when it cannot run part of
    /// itself and its own case does not match. An error is a step before the cases ran that failed,
    /// such as a missing tool or a failed build.
    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Executed>;
}
