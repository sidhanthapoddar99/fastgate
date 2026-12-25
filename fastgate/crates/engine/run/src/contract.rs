//! The runner contract every language plugs into: what a runner can do, how it builds, lists and
//! runs cases, and where its results go. Selection, budgets, timings and reports read only these
//! types, so a new language is one runner, not a new tool.

use crate::case::{CaseId, CaseResult};
use crate::process::Launcher;
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_reuse::program::{Mode, Passes, Under};
use fastgate_workspace::config::Run;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// What a runner's list step names, because tools list at different grains: one lists every
/// case, another lists files or only top-level tests, and a plain command is one case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Grain {
    Case,
    File,
    TopLevel,
    Whole,
}

/// What a runner can do, stated once so the run never assumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub grain: Grain,
    /// The runner can run a chosen subset of its cases.
    pub filter: bool,
}

/// Which cases to admit and when to stop admitting them.
#[derive(Clone, Copy)]
pub enum Schedule<'a> {
    /// Every selected case.
    Full,
    /// Every selected case until the first failure the runner can verify.
    FailFast,
    /// Only these cases: the neighbours of a first failure, rerun to investigate it.
    Around(&'a [CaseId]),
}

#[derive(serde::Deserialize, Serialize)]
pub struct CasePriority {
    pub case: CaseId,
    pub last_failed: bool,
    pub p95: Option<Duration>,
}

/// The threads of a target whose runner starts its test processes one by one, as its run counts them.
pub trait Slots: Sync {
    /// The target goes on with `wanted` processes, on one thread each. Gives how many of them may run,
    /// which is always one at least. The threads beyond `wanted` go to the run's other work.
    fn hold(&self, wanted: u32) -> u32;
}

/// What a runner reads about the target it runs.
pub struct RunCtx<'a> {
    /// The project root, the base of every path in the config.
    pub root: &'a Path,
    pub target: &'a str,
    pub run: &'a Run,
    /// This target's folder for this run, made by this run alone: its report and any tool config.
    pub folder: &'a fastgate_base::fs::claimed::Claimed,
    /// The run's own folder, which its coordinator made and every worker of the run verified. Work
    /// that one target does with the run's other targets, such as sharing their test slots, meets
    /// here.
    pub invocation_folder: &'a fastgate_base::fs::claimed::Claimed,
    pub scratch: &'a fastgate_exec::scratch::Scratch,
    /// The cases to leave out. A runner starts none of them, whatever the filter takes, and reports
    /// each one it found and the filter takes as skipped.
    pub left_out: &'a [CaseId],
    /// How many test processes may run at once, from the run's share of the machine.
    pub width: u32,
    /// Where that can change while the target runs.
    pub(crate) slots: Option<&'a dyn Slots>,
    /// The histories of cases in their runner's case IDs.
    pub case_order: &'a [CasePriority],
    /// The files the run's change holds, relative to `root`, empty for a run over no change. A
    /// runner may start the tests nearest them first. It never leaves a test out for them.
    pub changed: &'a [String],
    /// Starts every child under the target's guard, scope, variables and log.
    pub launcher: &'a Launcher,
    pub(crate) cases: Option<&'a crate::session::resources::Cases<'a>>,
    /// The ID every worker of this one run shares and no other run has, so work one target does
    /// for the whole run can be found by the run's other targets and by no later run.
    pub invocation: &'a str,
    /// Where the target's build outputs go, when its language manages them.
    pub placement: Option<&'a crate::placement::Placement>,
    /// Whether a shared build record should carry the builder's compiler version answer.
    pub builder_compiler: BuilderCompiler<'a>,
    pub(crate) probes: Option<crate::verdict_cache::Probes<'a>>,
    /// What the runner may do with each test program's own pass, `None` when the run reuses no
    /// pass of the target.
    pub programs: Option<&'a Programs>,
    /// Whether fastgate's own program can start under the target's `wrap`.
    pub leads_back: crate::verdict_cache::LeadsBack<'a>,
    /// Exact list selected from the initial snapshot, when one was taken.
    pub test_files: Option<&'a [String]>,
    /// How to handle test results saved by the runner itself.
    pub replay: ToolReplay,
    /// The target that this one is a part of.
    pub(crate) part_of: Option<&'a str>,
    /// Hears which of its tests have run for a while.
    pub(crate) hears: &'a crate::running::Hears<'a>,
}

impl RunCtx<'_> {
    /// How many of `wanted` test processes may run now, on one thread each, and always one at least.
    /// The target keeps a thread for each of those. A runner asks again when it has work for another
    /// number of them, and what it needs no more goes to the run's other work.
    pub fn hold(&self, wanted: u32) -> u32 {
        let own = || wanted.clamp(1, self.width.max(1));
        self.slots.map_or_else(own, |slots| slots.hold(wanted))
    }

    /// The target as the run names it, which is the whole one for a part.
    pub fn whole_target(&self) -> &str {
        self.part_of.unwrap_or(self.target)
    }
}

/// A runner's test results are independent of its build cache.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolReplay {
    /// The runner may consult its own result cache.
    Allow,
    /// Forget earlier results after a file edit that a tool's size and time checks can miss.
    Forget,
    /// The runner cannot account for this target's state. Execute every selected test.
    Off,
}

/// What a run lets a runner do with a test program's own pass.
pub struct Programs {
    pub mode: Mode,
    /// The digest of the part of the target's key that no file holds: its action, settings and
    /// environment, written as the target's key writes them. A program's key holds it, so a pass
    /// is kept only under the same. It holds the names of the ignored entries that the run watches
    /// too, because a test never ran beside a new one.
    pub settled: String,
    /// Those entries. The watch tells what a test opens there, so no key counts what lies in them.
    pub watched: Vec<PathBuf>,
    sample: fastgate_cache::ordinary::SampleRate,
    left: Mutex<Vec<(Passes, Vec<Under>)>>,
    told: Mutex<Vec<String>>,
}

impl Programs {
    pub(crate) fn new(
        mode: Mode,
        (settled, watched): (String, Vec<PathBuf>),
        sample: fastgate_cache::ordinary::SampleRate,
    ) -> Self {
        Self {
            mode,
            settled,
            watched,
            sample,
            left: Mutex::default(),
            told: Mutex::default(),
        }
    }

    /// Leaves with the run the passes of tests that passed while their keys held. The run keeps them
    /// once it knows that the tests read no ignored file that nothing names.
    pub fn leave(&self, passes: Passes, under: Vec<Under>) {
        let mut left = self.left.lock().unwrap_or_else(PoisonError::into_inner);
        left.push((passes, under));
    }

    /// Says for `fastgate why` what the runner found of the tests' passes, one line at a time.
    pub fn tell(&self, line: String) {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.push(line);
    }

    /// Every line that a runner told.
    pub(crate) fn told(&self) -> Vec<String> {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut told)
    }

    /// Every pass that a runner left.
    pub(crate) fn left(self) -> Vec<(Passes, Vec<Under>)> {
        self.left
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the run checks this kept pass by running its program, at the rate it checks a
    /// target's. A draw that cannot be made checks.
    pub fn draw(&self) -> bool {
        self.sample.sample().unwrap_or(true)
    }
}

/// The file in a run's folder that is there once a build of the run in the checkout's own folder has
/// ended. A run that would build in the same folder waits for it in the queue.
pub const BUILT: &str = "first-build-ended";

impl RunCtx<'_> {
    /// Says that a build ended, however it did, so the next run may use the folder. A run that is
    /// not told starts when this one ends, or when it has waited long enough.
    pub fn build_ended(&self) {
        if matches!(
            self.placement,
            None | Some(crate::placement::Placement::Disk(_))
        ) {
            let _ = std::fs::File::create(self.invocation_folder.path().join(BUILT));
        }
    }

    /// Ask a tool before the first workload, taking its answer from the target's lookup
    /// only when the question and the whole environment are the same. Without a fallback
    /// timeout this only reads the lookup, leaving the caller to handle a miss.
    pub fn ask_initial(
        &self,
        query: &crate::language::ToolQuery,
        fallback: Option<Duration>,
    ) -> Option<String> {
        self.launcher
            .ask_with(query, fallback, self.probes.as_ref())
    }

    /// Report why this target could not start. The runner decides whether the cause
    /// includes a command that the user can run next.
    pub fn cannot_start(&self, why: &str) -> fastgate_diag::Diagnostic {
        fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::run::CANNOT_START,
            format!("target `{}`: {why}", self.target),
        )
    }

    /// The hard cap of one case: three times its budget, never past the target's timeout, and the
    /// timeout itself with no budget, so no case runs without a limit.
    pub fn case_cap(&self) -> Duration {
        case_cap(self.run.budget, self.run.timeout)
    }

    /// The outer limit of any one process the target starts, whatever runs inside it.
    pub fn target_cap(&self) -> Duration {
        self.run.timeout
    }
}

fn case_cap(budget: Option<Duration>, timeout: Duration) -> Duration {
    budget.map_or(timeout, |budget| budget.saturating_mul(3).min(timeout))
}

#[cfg(test)]
#[test]
fn the_hard_case_cap_is_three_budgets_within_the_target_timeout() {
    let budget = Some(Duration::from_secs(1));
    let timeout = fastgate_workspace::config::DEFAULT_TIMEOUT;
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

mod filter;
pub use filter::Filter;

/// Where results go as each case ends, so a killed run keeps what finished and progress is live.
pub trait ResultSink {
    fn case(&mut self, result: CaseResult);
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
    /// The runner ended with its own exit for a run that ran no case, or otherwise proved an empty run.
    pub no_cases: bool,
}

/// Tool identity evidence when the runner supplies it.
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
    /// Things the target's output should say that do not change its verdict.
    pub warnings: Vec<fastgate_diag::Diagnostic>,
    pub built: Built,
}

/// What a runner says of the build that its tests came from. The default is a runner that says
/// nothing of one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Built {
    /// How the runner built the tests it ran, when it can build them more than one way, such as
    /// Rust's `group` or `alone` features. `None` when it built nothing or has one way.
    pub mode: Option<&'static str>,
    /// Present when the target used a build another target of the run made (read back from its
    /// shared record or followed live), with the compiler answer that builder recorded.
    pub shared: Option<SharedBuild>,
    /// The test executables the runner built and ran, as each was when its build ended. Empty when
    /// the runner builds none or does not name them.
    pub binaries: Vec<BuiltBinary>,
    /// What the stale-build guard emptied and rebuilt, when any fresh unit was untrusted.
    pub stale_guard: Option<fastgate_diag::StaleBuildGuard>,
    /// First-party inputs compiled into or named by build scripts of this target's build.
    pub compiled_inputs: Option<CompiledInputs>,
}

/// Whether a shared build record needs the builder's compiler version answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuilderCompiler<'a> {
    /// No target in this run can store a cached pass.
    Skip,
    /// The builder already read its compiler version report for its own snapshot.
    Known(&'a str),
    /// Another target in this run may store a pass, so the builder should read its compiler answer.
    Probe,
}

/// Evidence that a target used a build another target of the same run made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedBuild {
    /// The compiler version answer the builder recorded for that shared build, when known.
    pub compiler: Option<String>,
    /// Who made it and what that took. `None`: its record does not say.
    pub made: Option<MadeBuild>,
    /// How long this target waited for it.
    pub waited: std::time::Duration,
}

/// One build that a target made for itself and for whoever needs the same one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MadeBuild {
    /// The target that made it.
    pub made_by: String,
    /// The packages it was asked for by name. Empty when it was asked for all of them.
    pub packages: Vec<String>,
    /// When its first call began, in Unix milliseconds.
    pub started_ms: u64,
    pub wall_ms: u64,
    /// The processor time of its calls. `None` where nothing counted it.
    pub cpu_ms: Option<u64>,
    /// Whether it ended without an error.
    pub passed: bool,
}

/// One test executable a runner built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltBinary {
    /// The runner's name for it, stable across builds of the same code.
    pub id: String,
    pub path: PathBuf,
    /// The file as it was when the build ended; `None` when it could not be read then.
    pub identity: Option<fastgate_base::fs::inspect::Identity>,
}

impl Executed {
    /// A runner that stopped with `fault` before its run step started.
    pub fn stopped(fault: fastgate_diag::Diagnostic) -> Self {
        Self::new(Listing::Unknown(fault), None, Vec::new())
    }

    /// What a runner that names no tool and no build left.
    pub fn new(
        inventory: Listing,
        end: Option<RunEnd>,
        faults: Vec<fastgate_diag::Diagnostic>,
    ) -> Self {
        Self {
            inventory,
            end,
            faults,
            tool: ToolObservation::NotApplicable,
            warnings: Vec::new(),
            built: Built::default(),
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

    /// Whether a run of a target with `filter` takes `case`, which a pass of the whole target
    /// holds: by the rule that [`Runner::execute`] keeps to. `skipped` says that the whole run
    /// left the case out. `None` when its name does not tell, so the target has to run.
    /// `at` is the checkout and the target.
    fn recalls(
        &self,
        at: (&Path, &str),
        filter: &Filter,
        case: &CaseId,
        skipped: bool,
    ) -> Option<bool> {
        let _ = (at, skipped);
        Some(filter.takes(self.capabilities().grain, case))
    }
}
