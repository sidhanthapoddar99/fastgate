//! The runner contract every language plugs into: what a runner can do, how it builds, lists and
//! runs cases, and where its results go. Selection, budgets, timings and reports read only these
//! types, so a new language is one runner, not a new tool.

use crate::case::{CaseId, CaseResult};
use crate::process::Launcher;
use fastgate_workspace::config::Run;
use serde::Serialize;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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
    /// The histories of cases in their runner's case IDs.
    pub case_order: &'a [CasePriority],
    /// The files the run's change holds, relative to `root`, empty for a run over no change. A
    /// runner may start the tests nearest them first. It never leaves a test out for them.
    pub changed: &'a [String],
    /// Starts every child under the target's guard, scope, variables and log.
    pub launcher: &'a Launcher,
    /// The ID every worker of this one run shares and no other run has, so work one target does
    /// for the whole run can be found by the run's other targets and by no later run.
    pub invocation: &'a str,
    /// Where the target's build outputs go, when its language manages them.
    pub placement: Option<&'a crate::placement::Placement>,
    /// Whether a shared build record should carry the builder's compiler version answer.
    pub builder_compiler: BuilderCompiler<'a>,
    pub(crate) probes: Option<crate::verdict_cache::Probes<'a>>,
    /// Work the runner leaves for after the target's report is made.
    pub afterwards: &'a Afterwards,
    /// What the runner may do with each test program's own pass, `None` when the run reuses no
    /// pass of the target.
    pub programs: Option<&'a Programs>,
    /// Exact list selected from the initial snapshot, when one was taken.
    pub test_files: Option<&'a [String]>,
    /// How to handle test results saved by the runner itself.
    pub replay: ToolReplay,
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
    pub mode: fastgate_reuse::program::Mode,
    /// The digest of the part of the target's key that no file holds: its action, settings and
    /// environment, written as the target's key writes them. A program's key holds it, so a pass
    /// is kept only under the same.
    pub settled: String,
    sample: fastgate_cache::ordinary::SampleRate,
}

impl Programs {
    pub(crate) fn new(
        mode: fastgate_reuse::program::Mode,
        settled: String,
        sample: fastgate_cache::ordinary::SampleRate,
    ) -> Self {
        Self {
            mode,
            settled,
            sample,
        }
    }

    /// Whether the run checks this kept pass by running its program, at the rate it checks a
    /// target's. A draw that cannot be made checks.
    pub fn draw(&self) -> bool {
        self.sample.sample().unwrap_or(true)
    }
}

/// Work a runner leaves for after its target's report is made, because it is not the target's
/// own: such as lending the target's idle test slots to the run's other targets until they need
/// them no more. Its time is never the target's, so the report's wall and waiting leave it out.
/// The work runs once, in the order it was left, with a way to note lines in the target's log.
#[derive(Default)]
pub struct Afterwards(std::sync::Mutex<Vec<After>>);

type After = Box<dyn FnOnce(&dyn Fn(&str)) + Send>;

impl Afterwards {
    /// Leaves `work` for after the target's report.
    pub fn defer(&self, work: impl FnOnce(&dyn Fn(&str)) + Send + 'static) {
        self.work().push(Box::new(work));
    }

    /// Runs every piece of work left so far, each once. A runner that starts again on the same
    /// target runs what an earlier pass left first, so the two never overlap.
    pub fn run(&self, note: &dyn Fn(&str)) {
        let work = std::mem::take(&mut *self.work());
        for work in work {
            work(note);
        }
    }

    fn work(&self) -> std::sync::MutexGuard<'_, Vec<After>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl RunCtx<'_> {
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

    /// The error a runner gives when this filter takes none of `target`'s cases: the ordinary miss
    /// another target's match may excuse.
    pub fn missed(&self, target: &str) -> fastgate_diag::Diagnostic {
        fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING,
            format!(
                "target `{target}`: {} `{}` matches none of its cases",
                self.flag(),
                self.text()
            ),
        )
    }
}

#[cfg(test)]
#[test]
fn a_filter_that_takes_no_case_names_its_flag_and_text() {
    let code = &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING;
    for (filter, said) in [
        (
            Filter::Holds("parse".into()),
            "target `api`: --filter `parse` matches none of its cases",
        ),
        (
            Filter::Case(CaseId("pkg::parse".into())),
            "target `api`: --case `pkg::parse` matches none of its cases",
        ),
    ] {
        let miss = filter.missed("api");
        assert_eq!(miss.code.id, code.id);
        assert_eq!(miss.severity, fastgate_diag::Severity::Error);
        assert_eq!(miss.cause, said);
    }
}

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
    /// How the runner built the tests it ran, when it can build them more than one way, such as
    /// Rust's `group` or `alone` features. `None` when it built nothing or has one way.
    pub build_mode: Option<&'static str>,
    /// Present when the target used a build another target of the run made (read back from its
    /// shared record or followed live), with the compiler answer that builder recorded.
    pub shared_build: Option<SharedBuild>,
    /// The test executables the runner built and ran, as each was when its build ended. Empty when
    /// the runner builds none or does not name them.
    pub binaries: Vec<BuiltBinary>,
    /// What the stale-build guard emptied and rebuilt, when any fresh unit was untrusted.
    pub stale_guard: Option<fastgate_diag::StaleBuildGuard>,
    /// First-party inputs compiled into or named by build scripts of this target's build.
    pub compiled_inputs: Option<CompiledInputs>,
}

/// Recorded state of one first-party compiled or build-script input from the guard's build record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CompiledDigest {
    #[serde(with = "hex32")]
    File([u8; 32]),
    Absent,
    Dir,
    Link(String),
}

mod hex32 {
    use serde::{Deserializer, Serializer, de};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&fastgate_base::hex::encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let text: &str = serde::Deserialize::deserialize(d)?;
        fastgate_base::hex::decode32(text)
            .ok_or_else(|| de::Error::custom("expected 64 hex digits"))
    }
}

/// What a Rust target's build read in first-party packages, as the stale-build guard recorded it.
/// A pass of the target is stored with a stamp for each input its declared inventory lacks.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompiledInputs {
    /// Each absolute path with what the build found there.
    pub files: BTreeMap<PathBuf, CompiledDigest>,
    /// Files the same build compiled for another target. A parallel watcher
    /// can see these reads. They never enter this target's input digest.
    #[serde(skip)]
    pub peer_files: Vec<PathBuf>,
    /// The folders Cargo writes the build into (`target_dir`, `build_dir`).
    pub output_dirs: BTreeSet<PathBuf>,
    /// Why no pass may rest on this build, when what it read is not known in full.
    pub refusal: Option<String>,
    /// The environment variables the build read, as build scripts and the compiler named them.
    pub env_vars: BTreeSet<String>,
}

impl CompiledInputs {
    /// Adds what another part of the same build read. One path with two contents means that it
    /// changed between the two, so no pass may rest on them.
    pub fn merge(&mut self, other: Self) {
        if self.refusal.is_none() {
            self.refusal = other.refusal;
        }
        for (path, digest) in other.files {
            match self.files.entry(path) {
                Entry::Vacant(slot) => {
                    slot.insert(digest);
                }
                Entry::Occupied(known) if *known.get() != digest => {
                    let why = format!("{} changed during the build", known.key().display());
                    self.refusal.get_or_insert(why);
                }
                Entry::Occupied(_) => {}
            }
        }
        self.peer_files.extend(other.peer_files);
        self.output_dirs.extend(other.output_dirs);
        self.env_vars.extend(other.env_vars);
    }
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedBuild {
    /// The compiler version answer the builder recorded for that shared build, when known.
    pub compiler: Option<String>,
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
            build_mode: None,
            shared_build: None,
            binaries: Vec::new(),
            stale_guard: None,
            compiled_inputs: None,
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
