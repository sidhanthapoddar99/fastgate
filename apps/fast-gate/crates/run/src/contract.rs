//! The runner contract every language plugs into: what a runner can do, how it prepares, lists and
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
    /// The hard cap of one case: three times its budget.
    pub fn case_cap(&self) -> Option<Duration> {
        self.run.budget.map(|b| b * 3)
    }
}

/// The cases a runner offers, at its grain, in its own order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    pub cases: Vec<CaseId>,
}

/// Which listed cases to run: all of them, or the named ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseSelection {
    All,
    Only(Vec<CaseId>),
}

impl CaseSelection {
    /// The cases this selection takes from `inventory`, in the inventory's order.
    pub fn of<'a>(&'a self, inventory: &'a Inventory) -> Vec<&'a CaseId> {
        match self {
            Self::All => inventory.cases.iter().collect(),
            Self::Only(ids) => inventory.cases.iter().filter(|c| ids.contains(c)).collect(),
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
}

/// A language's runner. `Prepared` is what its prepare step leaves for the list and run steps,
/// such as the paths of the built test programs.
pub trait Runner {
    type Prepared;

    fn capabilities(&self) -> Capabilities;

    /// Builds what the cases need. It runs inside the run's share of the machine and the memory
    /// guard. The runner's tool and version are part of what it returns.
    fn prepare(&self, ctx: &RunCtx<'_>)
    -> fast_gate_diag::Result<(Self::Prepared, Option<String>)>;

    /// The cases the target selects, at the runner's grain.
    fn list(
        &self,
        ctx: &RunCtx<'_>,
        prepared: &Self::Prepared,
    ) -> fast_gate_diag::Result<Inventory>;

    /// Runs the selected cases, sending each result to `sink` as it ends.
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        prepared: &Self::Prepared,
        selection: &CaseSelection,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<RunEnd>;
}
