//! The runner contract every language plugs into: what a runner can do, how it builds, lists and
//! runs cases, and where its results go. Selection, budgets, timings and reports read only these
//! types, so a new language is one runner, not a new tool.

use crate::case::{CaseId, CaseResult};
use crate::process::Launcher;
use fastgate_config::Run;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

mod subset;
pub use subset::CaseSubset;

/// The proof carried by a queued Rust case attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RustCaseMode {
    #[default]
    TracedProducer,
    RetiredExecutables,
}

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
    /// The runner stops one case at a time limit itself. Without it, fastgate kills the whole
    /// process tree as the backstop.
    pub per_case_timeout: bool,
    pub database: DatabaseMode,
    /// The runner can run a chosen subset of its cases.
    pub filter: bool,
}

/// The target's history snapshot for either nextest engine.
#[derive(Default)]
pub struct CasePriorities {
    pub external: Vec<(CaseId, i32)>,
    pub bundled: Vec<CasePriority>,
}

#[derive(serde::Deserialize, Serialize)]
pub struct CasePriority {
    pub case: CaseId,
    pub last_failed: bool,
    pub p95: Option<Duration>,
}

/// What a runner reads about the target it runs.
pub struct RunCtx<'a> {
    /// The project root, the base of every path in the config.
    pub root: &'a Path,
    pub target: &'a str,
    pub run: &'a Run,
    /// This target's folder for this run, made by this run alone: its report and any tool config.
    pub folder: &'a crate::folder::Folder,
    pub scratch: &'a crate::folder::Scratch,
    /// How many test processes may run at once, from the run's share of the machine.
    pub width: u32,
    /// Cases to start first, highest priority first, from the timing history.
    pub priorities: &'a [(CaseId, i32)],
    /// The bundled runner's history, in this test program's case IDs.
    pub case_order: &'a [CasePriority],
    /// A private coordinator plan. User name filters never supply this field.
    pub subset: Option<&'a CaseSubset>,
    /// Starts every child under the target's guard, scope, variables and log.
    pub launcher: &'a Launcher,
    pub(crate) cargo_placement: Option<&'a crate::builds::Placement>,
}

impl RunCtx<'_> {
    pub(crate) fn cargo_command(&self, args: Vec<String>) -> Vec<String> {
        match self.cargo_placement {
            Some(placement) => placement.cargo_command(args),
            None => args,
        }
    }

    /// The hard cap of one case: three times its budget, never past the target's timeout, and the
    /// timeout itself with no budget, so no case runs without a limit.
    pub fn case_cap(&self) -> Option<Duration> {
        Some(case_cap(self.run.budget, self.run.timeout))
    }

    /// The outer limit of any one process the target starts, whatever runs inside it.
    pub fn target_cap(&self) -> Option<Duration> {
        Some(self.run.timeout)
    }
}

fn case_cap(budget: Option<Duration>, timeout: Duration) -> Duration {
    budget.map_or(timeout, |budget| budget.saturating_mul(3).min(timeout))
}

#[cfg(test)]
#[test]
fn the_hard_case_cap_is_three_budgets_within_the_target_timeout() {
    let budget = Some(Duration::from_secs(1));
    let timeout = fastgate_config::DEFAULT_TIMEOUT;
    assert_eq!(timeout, Duration::from_secs(3600));
    assert_eq!(case_cap(budget, timeout), Duration::from_secs(3));
    assert_eq!(
        case_cap(budget, Duration::from_secs(2)),
        Duration::from_secs(2)
    );
    assert_eq!(case_cap(None, timeout), timeout);
}

/// What a runner knows of the cases a target selects. A runner gives `Cases` before the name
/// filter; the driver narrows it, so a judged [`Listing`] is the cases selected after the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The cases, at the runner's grain, by their private IDs, in the runner's own order.
    Cases(Vec<CaseId>),
    /// The filter takes none of the target's cases. Only this, with every producer clean, is the
    /// ordinary miss another target's match may excuse.
    Missed(fastgate_diag::Diagnostic),
    /// The build failed before any case was listed: the code's fault, exit 1 when nothing else
    /// went wrong.
    Unbuilt(fastgate_diag::Diagnostic),
    /// Why the cases are not known.
    Unknown(fastgate_diag::Diagnostic),
}

/// Which cases of a target a run keeps.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Filter {
    /// The cases whose own name, without its group such as a test program, holds this text.
    Holds(String),
    /// The one case with this whole ID.
    Case(CaseId),
}

impl Filter {
    /// One rule for every runner, so the cases fastgate expects are the cases the runner was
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

    /// The runner verified and applied the exact internal selection.
    fn applied_subset(&mut self, _: &CaseSubset) {}

    /// Hold the recorded Rust producer through judging and any coordinator proof read.
    fn rust_producer(&mut self, _: crate::folder::RustProducerLease) {}
}

/// The final per-case report a runner keeps, read after it ended. The streamed results give
/// progress; this is the record that is judged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    Read(Vec<CaseResult>),
    /// The runner wrote none.
    Missing,
    /// Why the report could not be read, or was refused.
    Unreadable(String),
}

impl Report {
    /// The rows, when the report was read.
    pub fn rows(&self) -> Option<&[CaseResult]> {
        match self {
            Self::Read(rows) => Some(rows),
            _ => None,
        }
    }
}

/// How a runner's run step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    /// The runner's exit status; `None` when it was killed by a signal.
    pub exit: Option<i32>,
    /// Whether fastgate killed the process tree at its time cap.
    pub killed: bool,
    pub report: Report,
    /// The runner ended in a way that is no test result, such as a setup error, or a signal it
    /// did not get from fastgate, so a failed case beside it does not explain it.
    pub crashed: bool,
    /// The runner ended with its own exit for a run that ran no case, such as nextest's 4.
    pub no_cases: bool,
}

/// The version check is required on every nextest attempt, and never run for a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolObservation {
    NotApplicable,
    Read(String),
    Failed(fastgate_diag::Diagnostic),
}

impl ToolObservation {
    pub fn shown(&self) -> Option<String> {
        match self {
            Self::Read(version) => Some(version.clone()),
            Self::NotApplicable | Self::Failed(_) => None,
        }
    }
}

/// A priority attempt kept when nextest refused the setup before starting any work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityRefusal {
    pub end: RunEnd,
    pub tool: ToolObservation,
    pub faults: Vec<fastgate_diag::Diagnostic>,
}

/// What a runner's one call left. Every fault is kept in `faults`, in the order it happened, and
/// a later one never stands in place of an earlier one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executed {
    /// Every case the target selects, at the runner's grain, before the name filter.
    pub inventory: Listing,
    /// How the run step ended; `None` when it never started.
    pub end: Option<RunEnd>,
    /// Faults of any producer or observation beside the run step's end.
    pub faults: Vec<fastgate_diag::Diagnostic>,
    /// The runner's tool and version, when it has one.
    pub tool: ToolObservation,
    pub prior_attempts: Vec<PriorityRefusal>,
    /// Optional observations from one guarded Rust producer and its individually retired cases.
    pub rust_cases: Option<Box<RustCaseEvidence>>,
    /// Things the target's output should say that do not change its verdict.
    pub warnings: Vec<fastgate_diag::Diagnostic>,
}

pub use crate::nextest::CaseRecord;

/// Retired Rust observations. The judge still decides the verdict and later credit checks the
/// producer's inputs over its whole lifetime before reusing any case.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustCaseEvidence {
    #[serde(default)]
    pub mode: RustCaseMode,
    pub started_unix_ns: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<fastgate_observe::QuestionLog>,
    pub producer_workspace: std::path::PathBuf,
    pub discovery_execs: Vec<RustDiscoveryExec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_discovery: Vec<RustRuntimeDiscovery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer_directory: Option<crate::folder::RustProducerDirectory>,
    pub executables: Vec<fastgate_observe::ordinary::InputStamp>,
    /// Content identity of each nextest binary and the producer outputs it can load.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub cohort_digests: std::collections::BTreeMap<String, [u8; 32]>,
    pub cases: Vec<CaseRecord>,
}

impl RustCaseEvidence {
    pub fn valid_mode(&self) -> bool {
        match self.mode {
            RustCaseMode::TracedProducer => {
                self.producer.is_some() && self.runtime_discovery.is_empty()
            }
            RustCaseMode::RetiredExecutables => {
                self.producer.is_none()
                    && self.producer_directory.is_none()
                    && self.discovery_execs.is_empty()
                    && !self.runtime_discovery.is_empty()
            }
        }
    }
}

/// A successful direct inventory launch of a pinned executable.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustRuntimeDiscovery {
    pub pid: u32,
    pub path: std::path::PathBuf,
}

/// One successful direct inventory launch, tied to its exact question in the producer trace.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RustDiscoveryExec {
    pub order: u64,
    pub pid: u32,
    pub path: std::path::PathBuf,
}

impl Executed {
    /// A runner that stopped with `fault` before its run step started.
    pub fn stopped(fault: fastgate_diag::Diagnostic) -> Self {
        Self {
            inventory: Listing::Unknown(fault),
            end: None,
            faults: Vec::new(),
            tool: ToolObservation::NotApplicable,
            prior_attempts: Vec::new(),
            rust_cases: None,
            warnings: Vec::new(),
        }
    }
}

/// A language's runner.
pub trait Runner {
    fn capabilities(&self) -> Capabilities;

    /// Builds, lists and runs the target's cases in one child of the target's launcher, so a
    /// guard's fixed cost is paid once per target, and sends each result to `sink` as it ends.
    /// With a filter, it runs only the cases [`Filter::matches`] takes, and none when it cannot
    /// run part of itself and its own case does not match. Whatever fails, every fault and every
    /// end it saw is in what it returns, so the judge weighs all of it.
    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut crate::session::Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed;
}
