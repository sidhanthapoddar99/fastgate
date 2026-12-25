//! One run of several targets: the share of the machine taken before any prepare and held until
//! every process tree retired, the steps run once each before the targets that need them, then
//! each target in turn at the run's full width.
//!
//! With the guard on, the whole run lives in one slice with swap off, stopped on every return path
//! and on a signal. With it off, fastgate reaps and kills its children's trees through `/proc`. A
//! fault in one target or step is that target's result: the targets that finished keep theirs.

mod around;
mod environment;
mod fail_fast;
pub(crate) mod go_flags;
pub mod graph;
mod parts;
mod per_file;
pub(crate) mod resources;
mod reuse;
pub use resources::{
    GenerationGuard, ResourceFault, ResourceGrant, RunServices, SharedRequest, SharedTicket,
    check_programs, copies_on, end_inside, ends_with_its_service, forget_copy, is_lost,
    recover_resource, resource_order, service_content,
};
mod steps;
mod target;
mod watchers;

pub(crate) use environment::inherited;
pub use fail_fast::{CaseOutcome, Move, NativeStop, Phase, Stopped, TargetCompletion};
pub use go_flags::GoFlags;
pub(crate) use parts::case_name;
pub use parts::{PartReport, StopReason, reused_part};
pub(crate) use resources::resource_order::filter_of;
pub use reuse::{keyed_environment, may_reuse, reused_report};
pub use steps::Prepared;

use crate::case::{CaseId, Reported};
use crate::contract::{BuilderCompiler, CasePriority, Filter, ToolReplay};
use crate::driver::Event;
use crate::machine::{LoadWatch, Machine, Seen, Share};
use crate::skips::SkipList;
use crate::verdict::{CaseStatus, Judged, TargetStatus};
use crate::verdict_cache::{self, Mark};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::room::Room;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::guard::{self, Guard};
use fastgate_exec::process::left::Left;
use fastgate_exec::process::owned;
use fastgate_workspace::config::Config;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What a run is asked to do.
pub struct Request<'a> {
    pub root: &'a Path,
    pub config: &'a Config,
    /// The targets to run, in order.
    pub targets: &'a [String],
    /// A supervised worker can execute a single part of its assigned parent.
    pub part: Option<&'a String>,
    /// The checked tracked inventory for each per-file command target.
    pub file_cases: Option<&'a BTreeMap<String, crate::command::per_file::Plan>>,
    /// The runs of the leaves a Git-scoped selection narrowed, in place of the config's run.
    pub scoped: &'a BTreeMap<String, fastgate_workspace::config::Run>,
    /// The language crates that run targets and place their builds.
    pub languages: &'a crate::language::Languages<'a>,
    /// The run's own folder: logs, reports and tool configs.
    pub dir: &'a Folder,
    /// The coordinator's folder when this job writes to a child folder of its own.
    pub invocation_folder: &'a Folder,
    pub run_id: &'a str,
    /// The ID every worker of this one run shares and no other run has: the coordinator's run in
    /// a worker, else `run_id`.
    pub invocation: &'a str,
    /// Keep only the cases whose ID holds this text.
    pub filter: Option<&'a Filter>,
    /// What every log and result of the run hides: [`run_redactor`] of `config` and `filter`.
    pub redactor: crate::process::redact::Redactor,
    /// Cases to start first, per target.
    pub priorities: &'a BTreeMap<String, Vec<CasePriority>>,
    /// The files the run's change holds, relative to `root`, for runners to order by.
    pub changed: &'a [String],
    pub machine: &'a dyn Machine,
    pub case_key: &'a (dyn Fn(&str) -> Option<String> + Sync),
    pub scratch: &'a fastgate_exec::scratch::Scratch,
    /// Preparation verified by the coordinator of this leaf.
    pub prepared: Option<&'a Prepared>,
    pub build_cache: &'a crate::placement::Placement,
    /// Whether each target's children must run in a guarded slice.
    pub guard: Guard,
    /// Stop admitting work after the first failure the runner can verify.
    pub fail_fast: bool,
    /// Fence other jobs when this worker verifies the first failed case.
    pub close_on_failure: Option<&'a dyn Fn() -> fastgate_diag::Result<()>>,
    /// Remembers a mark of targets that the run did not look up.
    pub mark: &'a dyn Fn(&[&str], verdict_cache::Mark),
    /// Build children must respect the grant of this individual queue job.
    pub queue_job: bool,
    /// Whether another worker of this run may store a pass from a build this one makes, so a
    /// builder that stores none itself still names its compiler.
    pub shares_passes: bool,
    /// Hears which tests have run for a while. Nothing the run does depends on it.
    pub hears: &'a crate::running::Hears<'a>,
    /// The blocks of the project's recipes, which run before their targets do.
    pub recipes: Option<(&'a crate::recipes::Blocks<'a>, &'a crate::recipes::Moment)>,
}

/// One target's result.
pub struct TargetReport {
    pub name: String,
    pub status: TargetStatus,
    pub cases: Vec<Judged>,
    pub reused: Option<ReusedPass>,
    /// Cases the runner reported as skipped.
    pub skipped: usize,
    /// Their IDs, in a target that ran.
    pub skipped_cases: Vec<CaseId>,
    /// What the project's skip list did in a target that ran. A reused pass left out every case
    /// that the list leaves out today, because its key names them.
    pub skip_list: SkipList,
    pub diagnostics: Vec<Diagnostic>,
    /// The filter matched none of the target's cases and nothing else went wrong.
    pub filter_missed: bool,
    /// The texts of a filter of several that took none of the target's cases, which another target
    /// of the run may still take.
    pub unmatched: Vec<String>,
    /// The packages that the change reaches, when they built and none of them has a test to run.
    pub untested: Vec<String>,
    pub tool: Option<String>,
    /// The runner can run one chosen case, so a failure's rerun names it; else a rerun runs the
    /// whole target.
    pub filterable: bool,
    /// How the runner built the tests it ran, when it names one, such as Rust's `group` or
    /// `alone` features. `None` when nothing was built or the runner has one way to build.
    pub build_mode: Option<&'static str>,
    /// When its first red result was sure, in milliseconds since the Unix epoch: that of a case, as
    /// soon as its runner said it, or else the end of a target that failed. `None` for one with
    /// none, and for one that could not run.
    pub first_red_ms: Option<u64>,
    /// Present when the target used a build another target of the run made.
    pub shared_build: Option<crate::contract::SharedBuild>,
    /// The test executables the runner built and ran, as each was when its build ended.
    pub binaries: Vec<crate::contract::BuiltBinary>,
    /// Files that say that the build folder still holds the build of the tests, each with the digest
    /// of its content then.
    pub held_by: Vec<(PathBuf, [u8; 32])>,
    /// What the stale-build guard emptied and rebuilt, when it fired.
    pub stale_guard: Option<fastgate_diag::StaleBuildGuard>,
    /// First-party compiled and build-script inputs observed during this target's build.
    pub compiled_inputs: Option<fastgate_reuse::compiled::CompiledInputs>,
    /// From this run's grant to dispatch, including setup. Outside the target's wall time.
    pub in_run_queue_ms: Option<u64>,
    /// What it waited for others while it ran.
    pub waits: Waits,
    /// The longest wait for a process that the target or one of its cases left running.
    pub left_running: Option<Left>,
    /// How long its commands waited until the machine had room to start them. The target's wall
    /// time holds the wait, and no command's time or limit does.
    pub start_wait: Option<Room>,
    pub wall: Duration,
    pub peak_bytes: Option<u64>,
    /// The memory its processes held on average, when a cgroup measured it.
    pub average: Option<crate::process::busy::memory::Average>,
    pub build_placement: crate::placement::Placement,
    pub writes: Result<fastgate_exec::process::writes::Usage, &'static str>,
    /// What the peak covers, as this host measures it, or `none` when nothing measured it.
    pub peak_scope: &'static str,
    /// The CPU its processes used and the time none of them ran, when a cgroup measured them.
    pub busy: Option<crate::process::busy::Busy>,
    /// Where the time of its tests went, as its runner says each start and end. Empty for a target
    /// of several parts.
    pub test_times: crate::running::TestTimes,
    /// Where its time went: build calls, test processes and lock waits, as its runner timed them.
    pub phases: crate::process::Phases,
    pub log: PathBuf,
    pub parts: Vec<PartReport>,
}

/// What a target waited for others while it ran, inside its wall time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Waits {
    /// How long it waited and ran nothing itself: for a build of the run that serves it too, for a
    /// test slot or memory that other targets of the run held, or until the machine had room to
    /// start its command. `None` when nobody measured it.
    pub others: Option<Duration>,
    /// How long at least one of its cases waited for a place among the test database broker's own
    /// connections, which other runs held, whatever ran beside it. `None` without a database.
    pub broker: Option<Duration>,
}

impl Waits {
    /// Of two parts of one target that ran one after the other.
    fn and(self, other: Self) -> Self {
        Self {
            others: self.others.zip(other.others).map(|(a, b)| a + b),
            broker: match (self.broker, other.broker) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            },
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReusedPass {
    pub origin: String,
    pub passed: usize,
    /// The content of the ignored files that its steps left, where the pass rests on it. No report
    /// shows it.
    pub after_steps: Option<String>,
    /// In a run that keeps to some cases, what else its report says of them.
    pub chosen: Option<ChosenCases>,
}

/// What a reused pass says of the cases that a filter takes, beside their counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChosenCases {
    /// The texts of a filter of several that took none of the target's cases.
    pub unmatched: Vec<String>,
    /// The cases among them that the project's skip list leaves out.
    pub left_out: Vec<String>,
}

impl TargetReport {
    /// The report of a target whose own processes measured nothing, for the reason `why`.
    pub fn unmeasured(
        name: impl Into<String>,
        status: TargetStatus,
        log: PathBuf,
        why: &'static str,
    ) -> Self {
        Self {
            name: name.into(),
            status,
            cases: Vec::new(),
            reused: None,
            skipped: 0,
            skipped_cases: Vec::new(),
            skip_list: SkipList::default(),
            diagnostics: Vec::new(),
            filter_missed: false,
            unmatched: Vec::new(),
            untested: Vec::new(),
            tool: None,
            filterable: false,
            build_mode: None,
            first_red_ms: None,
            shared_build: None,
            binaries: Vec::new(),
            stale_guard: None,
            compiled_inputs: None,
            held_by: Vec::new(),
            in_run_queue_ms: None,
            waits: Waits::default(),
            left_running: None,
            start_wait: None,
            wall: Duration::ZERO,
            peak_bytes: None,
            average: None,
            build_placement: crate::placement::Placement::Disk(why.into()),
            writes: Err(why),
            peak_scope: "none",
            busy: None,
            test_times: Default::default(),
            phases: Default::default(),
            log,
            parts: Vec::new(),
        }
    }

    /// What storing a pass of this target reads, without what the run only shows.
    pub(crate) fn evidence(&self) -> Self {
        Self {
            cases: self.cases.clone(),
            skipped: self.skipped,
            skipped_cases: self.skipped_cases.clone(),
            skip_list: self.skip_list.clone(),
            unmatched: self.unmatched.clone(),
            diagnostics: self.diagnostics.clone(),
            build_mode: self.build_mode,
            shared_build: self.shared_build.clone(),
            compiled_inputs: self.compiled_inputs.clone(),
            held_by: self.held_by.clone(),
            ..Self::unmeasured(
                &self.name,
                self.status,
                self.log.clone(),
                "kept as evidence",
            )
        }
    }

    /// The leaves of the target that reused a pass, each with the steps that run before it.
    pub fn reused_leaves<'a>(
        &'a self,
        needs: &'a [String],
    ) -> impl Iterator<Item = (&'a str, &'a [String], &'a ReusedPass)> {
        let own = self.reused.iter().filter(|_| self.parts.is_empty());
        let own = own.map(|pass| (self.name.as_str(), &[][..], pass));
        let parts = self.parts.iter();
        own.chain(parts.filter_map(move |part| Some((part.name(), needs, part.reused()?))))
    }

    /// How many packages rested, because the change that the run is over cannot reach them.
    pub(crate) fn rested(&self) -> usize {
        let rested = self.cases.iter().filter(|case| case.result.rested);
        let packages: BTreeSet<_> = rested.map(|case| case.result.id.group()).collect();
        packages.len()
    }

    /// Takes the reused pass of `leaf` back for the reason `why`, so the target proves nothing.
    pub fn take_back(&mut self, leaf: &str, why: Diagnostic) {
        for part in self.parts.iter_mut().filter(|part| part.name() == leaf) {
            *part = PartReport::NotRun {
                name: leaf.to_owned(),
                reason: StopReason::CouldNotRun,
            };
        }
        self.reused = None;
        self.status = TargetStatus::NotRun;
        self.diagnostics.push(why);
    }

    /// Whether a part of the target reused its pass, so the target's time says little.
    pub fn reused_a_part(&self) -> bool {
        self.parts.iter().any(|part| part.reused().is_some())
    }

    /// The target's exit: the worst of its diagnostics, and never below what its status says, so
    /// a status that could not pass never reads as a pass.
    pub fn exit(&self) -> u8 {
        let said = fastgate_diag::exit_code(&self.diagnostics);
        let floor = match self.status {
            TargetStatus::Passed => 0,
            TargetStatus::NoTests if self.filter_missed => 0,
            TargetStatus::Failed | TargetStatus::NoTests => 1,
            TargetStatus::NotRun if said >= 2 => 0,
            TargetStatus::NotRun => 3,
        };
        said.max(floor)
    }
}

/// The exit of a run: the worst of its targets', so a passing target never excuses another's
/// fault: 3 when any could not run, else 1 when any failed, else 0.
pub fn exit_of(targets: &[TargetReport]) -> u8 {
    targets.iter().map(TargetReport::exit).max().unwrap_or(3)
}

/// One step's result.
pub struct StepReport {
    pub name: String,
    pub passed: bool,
    /// When it was to start, in milliseconds since the Unix epoch, so any wait for room is after
    /// it. `None` when it could not start.
    pub started_ms: Option<u64>,
    pub wall: Duration,
    pub log: PathBuf,
    /// Why the step could not start, when its log cannot say: it has no config, or its log or
    /// its child could not be made.
    pub why: Option<String>,
    /// How long it waited until the machine had room to start it, which its time leaves out.
    pub start_wait: Option<Room>,
}

/// A verified plan outcome that allows a run with zero producers to succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoWork {
    EveryChangeIgnored,
}

/// A whole run's result.
#[derive(Default)]
pub struct Report {
    pub no_work: Option<NoWork>,
    pub targets: Vec<TargetReport>,
    /// The filter as [`kept_filter`] gives it, when the run kept only some cases.
    pub filter: Option<Filter>,
    pub steps: Vec<StepReport>,
    pub width: u32,
    /// The queue that granted the share, or `none` when no target was run.
    pub queue: String,
    pub seen: Seen,
    /// Faults of the run itself, such as a unit that could not be stopped.
    pub diagnostics: Vec<Diagnostic>,
    pub stopped: Option<Stopped>,
    /// What the run's shared steps left for the leaves that need them, when it ran them.
    pub prepared: Option<Prepared>,
}

impl Report {
    /// The error of each text of `filter` that no target took, shown by `show`, which hides any
    /// secret a text holds. A run that stopped early left cases or targets unrun that could have
    /// taken any text, so it names none.
    pub fn missed_texts(&self, filter: &Filter, show: impl Fn(&str) -> String) -> Vec<Diagnostic> {
        if self.stopped.is_some() {
            return Vec::new();
        }
        let leaves = self.targets.iter();
        let leaves = leaves.map(|t| (t.filter_missed, t.unmatched.as_slice()));
        filter.missed_everywhere(leaves, show)
    }

    pub fn exit(&self) -> u8 {
        let diagnostics = fastgate_diag::exit_code(&self.diagnostics);
        if self.targets.is_empty() && self.steps.is_empty() && self.no_work.is_some() {
            return diagnostics;
        }
        if self.targets.is_empty() && !self.steps.is_empty() {
            return if self.steps.iter().all(|step| step.passed) {
                diagnostics
            } else {
                diagnostics.max(3)
            };
        }
        exit_of(&self.targets)
            .max(diagnostics)
            .max(u8::from(self.stopped.is_some()))
    }
}

/// Runs every requested target. With a `cache`, a target whose verified pass still matches is
/// reused instead.
pub fn run(
    req: &Request<'_>,
    progress: &mut dyn FnMut(Event<'_>),
    cache: Option<&mut verdict_cache::Run<'_>>,
) -> fastgate_diag::Result<Report> {
    // The passes of a run of other cases say nothing of this one.
    let cache = cache.filter(|cache| cache.keeps_to(req.filter));
    verify_assignment(req)?;
    graph::verify_serial_recipe(
        &req.config.graph,
        req.targets,
        req.part.map(String::as_str),
        req.filter,
    )?;
    let _shared_outputs = if uses_shared_paths(req) {
        if matches!(req.guard, Guard::Off) {
            return Err(guard::unavailable(
                "shared step paths need a recoverable run slice",
            ));
        }
        Some(req.scratch.lock_shared_outputs()?)
    } else {
        None
    };
    let mut serial = resources::Serial::new(req)?;
    let mut faults = Vec::new();
    let mut report = supervised(req, |share, homes, watch, done| {
        let (mut targets, stopped) = each_target(
            req,
            share,
            homes,
            watch,
            (done, &mut serial),
            progress,
            cache,
        );
        faults = serial.close(req);
        owned::hold_if_stopping();
        if req.filter.is_some() {
            spare_filter_misses(&mut targets);
        }
        (targets, stopped, None)
    })?;
    report.diagnostics.extend(faults);
    Ok(report)
}

/// Runs the shared steps `names` once for every leaf of the run that needs them, and leaves their
/// files in `staging`. They run in this run's own unit, as a target does, so their time limit and
/// the proof that their tree ended reach only them. `fresh` says whether they check their services
/// afresh, because a leaf that needs them may reuse no pass.
pub fn prepare(
    req: &Request<'_>,
    names: &[String],
    (staging, fresh): (std::path::PathBuf, bool),
    progress: &mut dyn FnMut(Event<'_>),
) -> fastgate_diag::Result<Report> {
    verify_assignment(req)?;
    let mut report = supervised(req, |share, homes, _, done| {
        let steps = (names, staging, fresh);
        let prepared = steps::shared(req, steps, (homes, share), (done, progress));
        (Vec::new(), None, Some(prepared))
    })?;
    let failure =
        (report.prepared.as_ref()).and_then(|prepared| steps::failure(prepared, &report.steps));
    report.diagnostics.extend(failure);
    Ok(report)
}

/// What a supervised run did: its targets, why it stopped, and the shared steps it ran.
type Ran = (Vec<TargetReport>, Option<Stopped>, Option<Prepared>);

/// Runs `work` on the run's share, in its own unit when it gets one, with its watchers on, and
/// reports it once every tree it started has retired.
fn supervised(
    req: &Request<'_>,
    work: impl FnOnce(&dyn Share, Option<&RunUnit>, &LoadWatch, &mut steps::Done) -> Ran,
) -> fastgate_diag::Result<Report> {
    // Targets and their prepare steps are serialized in this supervisor.
    let _adopting =
        owned::adopt_orphans().map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    let share = req.machine.reserve()?;
    let mut diagnostics = Vec::new();
    let watch = watchers::start(owned::install, LoadWatch::start)?;
    let slice = match guarded(req, share.as_ref(), &mut diagnostics) {
        Ok(slice) => slice,
        Err(d) => {
            watch.stop();
            return Err(d);
        }
    };
    let mut done = steps::Done::default();
    // Where the run makes no unit of its own, the lease's unit holds its targets.
    let homes = slice.as_ref().or_else(|| share.unit());
    let (targets, stopped, prepared) = work(share.as_ref(), homes, &watch, &mut done);
    let seen = watch.stop();
    // The slice stops, and the share is let go, only after every tree has retired.
    if let Some(slice) = slice
        && let Err(why) = slice.close()
    {
        req.scratch.retain_for_recovery();
        diagnostics.push(Diagnostic::error(&code::INTERRUPTED, why));
    }
    if owned::launches_blocked() {
        req.scratch.retain_for_recovery();
    }
    diagnostics.extend(req.languages.go_flags.take_warning());
    diagnostics.extend(environment::hidden_warning(req.root));
    let width = share.width();
    drop(share);
    Ok(Report {
        no_work: None,
        targets,
        filter: req.filter.map(|f| kept_filter(req.config, f)),
        steps: done.reports,
        width,
        queue: "machine".into(),
        seen,
        diagnostics,
        stopped,
        prepared,
    })
}

fn verify_assignment(req: &Request<'_>) -> fastgate_diag::Result<()> {
    let Some(part) = req.part else {
        return Ok(());
    };
    let [parent] = req.targets else {
        return Err(assignment_fault(part));
    };
    let id = fastgate_workspace::config::JobId::Part {
        parent: parent.clone(),
        name: part.clone(),
    };
    // A local worker still runs the parent's and the selected part's own needs.
    if req
        .config
        .graph
        .leaves(parent)
        .is_some_and(|leaves| leaves.iter().any(|leaf| leaf.id == id))
    {
        return Ok(());
    }
    Err(assignment_fault(part))
}

fn assignment_fault(part: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("part `{part}`: the worker could not verify its part and prepare assignment"),
    )
    .into()
}

fn uses_shared_paths(req: &Request<'_>) -> bool {
    req.targets
        .iter()
        .flat_map(|target| req.config.execution_names(target))
        .any(|name| {
            req.config
                .external
                .iter()
                .any(|external| external.targets.contains(name))
                || req
                    .config
                    .runs
                    .get(name)
                    .into_iter()
                    .flat_map(|run| &run.needs)
                    .filter_map(|step| req.config.steps.get(step))
                    .any(shared_paths)
        })
}

/// Steps that need the account's output lock stay under a single supervisor.
pub fn shared_paths(step: &fastgate_workspace::config::Step) -> bool {
    !step.outputs.is_empty()
        || step.inputs.iter().any(|path| {
            Path::new(&path.glob).is_absolute() || path.glob.contains(['*', '?', '[', '{'])
        })
}

/// The secrets known to the run, including credentials in its targets, steps and filter.
pub fn run_redactor(config: &Config, filter: Option<&Filter>) -> crate::process::redact::Redactor {
    let vars = config
        .runs
        .values()
        .flat_map(|r| &r.env)
        .chain(config.steps.values().flat_map(|s| &s.env))
        .map(|(k, v)| (k.as_str(), v.as_str()));
    let target_args = config
        .runs
        .values()
        .flat_map(|run| run.wrap.iter().chain(run.kind.arguments()));
    let blocks = config.recipes.blocks.values();
    let vars = vars.chain(blocks.flat_map(|block| {
        let set = block.env.iter().chain(&block.args);
        set.map(|(name, value)| (name.as_str(), value.as_str()))
    }));
    let step_args = config
        .steps
        .values()
        .flat_map(|step| step.wrap.iter().chain(&step.argv));
    let redactor = crate::process::redact::Redactor::open_to(&config.open_secrets)
        .with_process_and(vars)
        .with_arguments(target_args.chain(step_args));
    match filter {
        Some(filter) => redactor.with_filter(filter),
        None => redactor,
    }
}

/// The filter as records keep it: without the secrets the run knows.
pub fn kept_filter(config: &Config, f: &Filter) -> Filter {
    let redactor = run_redactor(config, Some(f));
    f.with_texts(|text| redactor.apply(text))
}

/// The run's slice with swap off, or with the guard off this process's own group, after making
/// fastgate the reaper of its children's trees. Either way the run's processes are recorded for a signal to stop.
/// Elsewhere the lease's unit holds the run, and none is made.
fn guarded(
    req: &Request<'_>,
    share: &dyn Share,
    diagnostics: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<Option<RunUnit>> {
    fastgate_exec::isolation::Backend::run_unit(&run_ask(req, share), diagnostics)
}

/// How long a run may wait before it starts, in the queue and for its own guard: the longest limit of
/// its targets. One with a shorter limit cannot end the wait of the others, whose results still count.
pub fn start_budget(config: &Config, targets: &[String]) -> Duration {
    let runs = targets.iter().filter_map(|name| config.runs.get(name));
    let longest = runs.map(|run| run.timeout).max();
    longest.unwrap_or(fastgate_workspace::config::DEFAULT_TIMEOUT)
}

/// The run's own unit, stopped when the run ends on any path.
pub(crate) use fastgate_exec::isolation::Unit as RunUnit;

/// What the run asks of its own unit.
fn run_ask<'a>(req: &'a Request<'_>, share: &'a dyn Share) -> fastgate_exec::isolation::RunAsk<'a> {
    fastgate_exec::isolation::RunAsk {
        guard: req.guard,
        lease: share.unit(),
        run_id: req.run_id,
        budget: start_budget(req.config, req.targets),
        scratch: req.scratch,
    }
}

fn pressure(
    watch: &LoadWatch,
    unread: impl FnOnce(&str) -> Diagnostic,
) -> crate::judge::evidence::Pressure {
    use crate::judge::evidence::Pressure;
    use fastgate_exec::capabilities::Probed;
    match watch.window().over_full_probed() {
        Probed::Known(None) => Pressure::NotApplicable,
        Probed::Known(Some(over_full)) => Pressure::Measured(over_full),
        Probed::Unread(why) => Pressure::Unread(unread(&why)),
    }
}

/// Runs each target in order, each after the steps it needs. A fault in one target is that
/// target's report. A failing case can stop admission to later targets.
fn each_target(
    req: &Request<'_>,
    share: &dyn Share,
    slice: Option<&RunUnit>,
    watch: &LoadWatch,
    (done, serial): (&mut steps::Done, &mut resources::Serial),
    progress: &mut dyn FnMut(Event<'_>),
    mut cache: Option<&mut verdict_cache::Run<'_>>,
) -> (Vec<TargetReport>, Option<Stopped>) {
    let mut shares_passes = req.shares_passes;
    if req.targets.len() > 1
        && req.part.is_none()
        && let Some(cache) = cache.as_deref_mut()
    {
        let asked = serial_snapshot_asked(req, share, slice, cache);
        if !asked.is_empty() {
            cache.prepare_starting_snapshots(&asked);
            shares_passes = true;
        }
    }
    let compiler = if shares_passes {
        BuilderCompiler::Probe
    } else {
        BuilderCompiler::Skip
    };
    let mut targets = Vec::new();
    let mut phase = Phase::Running;
    for (index, name) in req.targets.iter().enumerate() {
        let Some(run) = req.config.runs.get(name) else {
            targets.push(target::unknown(req, name));
            continue;
        };
        let t = target::In {
            name,
            run,
            index,
            share,
            slice,
            dir: req.dir,
            filter: req.filter,
            part: None,
            compiler,
        };
        let mut stage = Stage {
            serial,
            watch,
            done,
            progress,
            phase: &mut phase,
        };
        let delay = share
            .granted_at_ms()
            .and_then(|grant| fastgate_base::time::now_ms().checked_sub(grant));
        let mut report = match &run.kind {
            fastgate_workspace::config::RunKind::Parts(names) => {
                let names = req.part.map_or(names.as_slice(), std::slice::from_ref);
                parts::run(req, &t, names, &mut stage, cache.as_deref_mut())
            }
            _ => {
                let report = run_target(req, &t, &mut stage, cache.as_deref_mut());
                stage.serial.finished(req, &t, true);
                report
            }
        };
        progress(Event::End(name, report.status));
        if report.reused.is_none() && !report.wall.is_zero() {
            report.in_run_queue_ms = delay;
        }
        if let Some(cache) = cache.as_deref_mut() {
            cache.commands_ended();
        }
        targets.push(report);
        if !matches!(phase, Phase::Running) {
            phase.advance(Move::Finished(req.targets[index + 1..].to_vec()));
            break;
        }
    }
    if matches!(phase, Phase::Running) {
        phase.advance(Move::Finished(Vec::new()));
    }
    let Phase::Done(stopped) = phase else {
        unreachable!("the run must finish")
    };
    (targets, stopped)
}

/// Runs one whole target, after the steps it needs, unless its verified pass still matches.
fn run_target(
    req: &Request<'_>,
    t: &target::In<'_>,
    stage: &mut Stage<'_>,
    mut cache: Option<&mut verdict_cache::Run<'_>>,
) -> TargetReport {
    if let Some(by) = (req.recipes).and_then(|(blocks, moment)| blocks.blocked(t.name, moment)) {
        return steps::behind_recipe(t.name, by);
    }
    if let Some(d) = (cache.as_deref()).and_then(|cache| cache.forgotten(t.name)) {
        return faulted(t.name, t.dir.path().join(format!("{}.log", t.name)), d);
    }
    let pass = reuse::look_up(req, [*t], &[], cache.as_deref_mut(), stage.done).remove(t.name);
    if let Some(reused) = reused_by(t, pass, cache.as_deref_mut()) {
        return reused;
    }
    if let Some(cache) = cache.as_deref_mut() {
        cache.audit_steps_of(t.name);
    }
    let ran = steps::run_needed(
        req,
        t.run,
        cache.as_deref_mut(),
        (stage.done, stage.progress),
        t.slice,
        t.share,
    );
    if let Some((step, why)) = ran {
        return steps::blocked(req, t.name, &step, why.as_deref());
    }
    if let Some(reused) = reused_after_steps(t, cache.as_deref_mut()) {
        return reused;
    }
    launch(req, t, stage, cache).report
}

/// The report of `t` when a pass matches now that its steps have run.
fn reused_after_steps(
    t: &target::In<'_>,
    mut cache: Option<&mut verdict_cache::Run<'_>>,
) -> Option<TargetReport> {
    let pass = cache.as_deref_mut()?.look_up_after_steps(t.name);
    reused_by(t, pass, cache)
}

/// The report of `t` when it reuses `pass` and its log can name the run that made it.
fn reused_by(
    t: &target::In<'_>,
    pass: Option<verdict_cache::Reused>,
    cache: Option<&mut verdict_cache::Run<'_>>,
) -> Option<TargetReport> {
    let (reused, skipped) = pass?;
    let report = reuse::reused_report(t.dir, t.name, reused, skipped);
    if report.is_none()
        && let Some(cache) = cache
    {
        cache.forget(t.name);
    }
    report
}

/// Runs `t` between the marks that end its older passes: one before its first process, whatever
/// becomes of the run then, and one as soon as it ended red. Its block ends them too, from the first
/// red case on or once this process is gone. A run without a block marks its first red case.
fn launch(
    req: &Request<'_>,
    t: &target::In<'_>,
    stage: &mut Stage<'_>,
    mut cache: Option<&mut verdict_cache::Run<'_>>,
) -> target::Leaf {
    let since = Some(SystemTime::now());
    let block = (cache.as_deref()).and_then(|cache| cache.block(t.name));
    let held = block.map(verdict_cache::Held::new);
    let looked = (cache.as_deref_mut()).is_some_and(|cache| cache.mark(t.name, Mark::Start));
    let noted = !looked || held.is_none();
    if !looked {
        (req.mark)(&[t.name], Mark::Start);
    }
    let tells_red = cache.as_deref().and_then(|cache| cache.tells_red(t.name));
    let mut first_red = None;
    let progress = &mut *stage.progress;
    let mut watched = |event: Event<'_>| {
        if first_red.is_none() && case_failed(&event) {
            first_red = Some(fastgate_base::time::now_ms());
            // Whoever reads of the red after this can look for a pass at once.
            if let Some(held) = &held {
                held.let_go();
            }
            if let Some(tells_red) = &tells_red {
                tells_red.tell();
            }
            if noted {
                let since = since.filter(|_| held.is_none());
                (req.mark)(&[t.name], Mark::Failing { since });
            }
        }
        progress(event);
    };
    let mut stage = Stage {
        serial: stage.serial,
        watch: stage.watch,
        done: stage.done,
        progress: &mut watched,
        phase: stage.phase,
    };
    let mut leaf = start(req, t, &mut stage, cache.as_deref_mut());
    if looked {
        stage.serial.settled(t.name);
    }
    let ended_red = ended_red(&leaf.report);
    let failed = leaf.report.status == TargetStatus::Failed;
    leaf.report.first_red_ms = first_red.or_else(|| failed.then(fastgate_base::time::now_ms));
    let marked = match (ended_red, held.and_then(verdict_cache::Held::take)) {
        (true, block) => cache.is_some_and(|cache| cache.mark_red(t.name, block)),
        (false, Some(block)) => {
            match leaf.report.status == TargetStatus::Passed {
                true => block.lift(),
                false => block.stopped(),
            }
            true
        }
        (false, None) => true,
    };
    if !marked {
        (req.mark)(&[t.name], Mark::Red { since });
    } else if noted {
        // A red end is in the store by now, so what the run noted at the start is over.
        (req.mark)(&[t.name], Mark::Kept);
    }
    leaf
}

/// Whether `event` is the red result of a case, which no later event takes back.
fn case_failed(event: &Event<'_>) -> bool {
    let Event::Case(case) = event else {
        return false;
    };
    matches!(case.result.reported, Reported::Failed | Reported::TimedOut)
}

/// Whether a target that was launched ended red: it did not end green, whatever the fault. Two ends
/// say nothing of its tests: a filter that matched none of them, and a stop of the whole run. A
/// failed case counts in both.
pub(crate) fn ended_red(report: &TargetReport) -> bool {
    let failed = |case: &Judged| case.status == CaseStatus::Failed;
    let green = report.status == TargetStatus::Passed;
    report.cases.iter().any(failed) || !(green || report.filter_missed || owned::stopping())
}

/// Starts `t` fresh in the environment its key holds.
fn start(
    req: &Request<'_>,
    t: &target::In<'_>,
    stage: &mut Stage<'_>,
    cache: Option<&mut verdict_cache::Run<'_>>,
) -> target::Leaf {
    // An audit also watches leaves that were never eligible for a pass.
    let mut cache = cache.filter(|cache| cache.auditing() || may_reuse(t.name, t.run, cache));
    let mut workers = match resources::prepare(req, t, cache.as_deref(), stage.serial) {
        Ok(workers) => workers,
        Err(why) => return resources::blocked(req, t, why),
    };
    if let (Some(cache), Some(_)) = (cache.as_deref_mut(), &workers) {
        cache.resources_ready(t.name);
    }
    let replay = verdict_cache::tool_replay(
        req.config,
        t.name,
        t.part.map(|part| part.parent),
        cache.as_deref(),
    );
    // Before the watch begins, which then no longer says what it watches.
    let programs = cache
        .as_deref()
        .filter(|_| replay != ToolReplay::Off)
        .and_then(|cache| cache.programs(t.name));
    if let Some(cache) = cache.as_deref_mut() {
        cache.target_starts(t.name);
    }
    let compiler = cache
        .as_deref()
        .and_then(|cache| cache.compiler_answer(t.name))
        .map_or(t.compiler, BuilderCompiler::Known);
    let watch = (stage.watch, programs.as_ref(), replay);
    // Parts may follow their parent's steps or another part. Even the target's own steps
    // run between lookup and launch, and can change a tool's answer.
    let probes = cache
        .as_deref()
        .filter(|_| {
            req.targets.len() == 1
                && t.part.is_none()
                && t.run.needs.is_empty()
                && t.run.wrap.is_empty()
        })
        .and_then(|cache| cache.probes(t.name));
    let test_files = cache.as_deref().and_then(|cache| cache.test_files(t.name));
    let looked = cache.as_deref();
    let leads_back = match t.run.wrap.is_empty() {
        true => Some(true),
        false => looked.and_then(|cache| cache.leads_back(t.name)),
    };
    let started = target::In { compiler, ..*t };
    let leaf = resources::beside(req, &started, workers.as_mut(), |workers| {
        target::run(
            req,
            &started,
            workers,
            watch,
            stage.progress,
            stage.phase,
            (probes, test_files, leads_back),
        )
    });
    let leaf = match workers {
        Some(workers) => workers.close(req, t, leaf),
        None => leaf,
    };
    if !leaf.retired {
        stage.serial.finished(req, t, false);
    }
    if let Some(cache) = cache {
        cache.target_ends(t.name);
        if let Some(programs) = programs {
            cache.keep_programs(&leaf.report, programs);
        }
    }
    leaf
}

/// What every target of a run shares while it runs.
struct Stage<'a> {
    serial: &'a mut resources::Serial,
    watch: &'a LoadWatch,
    done: &'a mut steps::Done,
    progress: &'a mut dyn FnMut(Event<'_>),
    phase: &'a mut Phase,
}

fn serial_snapshot_asked(
    req: &Request<'_>,
    share: &dyn Share,
    slice: Option<&RunUnit>,
    cache: &verdict_cache::Run<'_>,
) -> Vec<(String, BTreeMap<String, String>)> {
    // Only Rust targets share a build, and only a shared build reads the snapshot.
    let rust = |name: &String| {
        let run = req.config.runs.get(name);
        run.is_some_and(|run| matches!(run.kind, fastgate_workspace::config::RunKind::Rust(_)))
    };
    let targets = req.targets.iter().enumerate();
    targets
        .filter(|(_, name)| rust(name))
        .filter_map(|(index, name)| reuse::keyed(req, (index, name), (share, slice), cache))
        .collect()
}

/// With a filter over several targets, the case may live in only some of them: a target the
/// filter missed with nothing else wrong then has no tests, with a warning, and the miss is an
/// error only when the filter matched no case in any target. Only the judge's own finding of a
/// clean miss is spared; any other fault beside a miss stands.
fn spare_filter_misses(targets: &mut [TargetReport]) {
    if targets.iter().all(|t| t.filter_missed) {
        return;
    }
    for t in targets {
        spare_filter_miss(t);
    }
}

fn spare_filter_miss(t: &mut TargetReport) {
    if !t.filter_missed {
        return;
    }
    t.status = TargetStatus::NoTests;
    for d in &mut t.diagnostics {
        if d.code.id == code::FILTER_MATCHES_NOTHING.id {
            d.severity = fastgate_diag::Severity::Warning;
        }
    }
}

/// Why a target none of whose processes started has no measurements.
const NOTHING_STARTED: &str = "no workload started";

/// The report of a target whose fault stopped it before anything of it ran, judged like any other.
fn faulted(name: &str, log: PathBuf, d: Diagnostic) -> TargetReport {
    let v = crate::verdict::decide(&crate::judge::evidence::Evidence::stopped(name, d));
    TargetReport {
        cases: v.cases,
        skipped: v.skipped.len(),
        skipped_cases: v.skipped,
        diagnostics: v.diagnostics,
        filter_missed: v.filter_missed,
        ..TargetReport::unmeasured(name, v.status, log, NOTHING_STARTED)
    }
}

/// What a target's `peak` covers: what this host's memory peaks count, or `none` with no peak.
fn peak_scope(peak: Option<u64>) -> &'static str {
    if peak.is_some() {
        fastgate_exec::isolation::host::peak_kind().scope()
    } else {
        "none"
    }
}

#[cfg(all(test, target_os = "linux"))]
mod fake_tests;
#[cfg(test)]
mod peak_scope_tests;
#[cfg(test)]
mod spare_tests;
#[cfg(test)]
mod start_budget_tests;
