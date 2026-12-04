//! One run of several targets: the share of the machine taken before any prepare and held until
//! every process tree retired, the steps run once each before the targets that need them, then
//! each target in turn at the run's full width.
//!
//! With the guard on, the whole run lives in one slice with swap off, stopped on every return path
//! and on a signal. With it off, fastgate reaps and kills its children's trees through `/proc`. A
//! fault in one target or step is that target's result: the targets that finished keep theirs.

mod around;
mod command_environment;
mod fail_fast;
pub mod graph;
pub use command_environment::CommandEnvironment;
mod observation;
pub use observation::{
    Observations, RustCaseRecordings, SubsetVerdict, has_persistent_environment,
    scrubbed_environment,
};
mod parts;
mod per_file;
mod staging;
pub use staging::{PrepareMode, Staging, prepare_cache_key};
mod steps;
mod target;
mod watchers;

pub(crate) use fail_fast::Move;
pub use fail_fast::{CaseOutcome, NativeStop, Phase, Stopped, TargetCompletion};
pub use parts::{PartReport, StopReason};

use crate::contract::{CasePriorities, CaseSubset, Filter};
use crate::driver::Event;
use crate::folder::Folder;
use crate::guard::{self, Guard};
use crate::machine::{LoadWatch, Machine, Need, Seen, Share};
use crate::process::{owned, scope};
use crate::verdict::{Judged, TargetStatus};
use fastgate_config::Config;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_process::client;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What a run is asked to do.
pub struct Request<'a> {
    pub root: &'a Path,
    pub config: &'a Config,
    /// The targets to run, in order.
    pub targets: &'a [String],
    /// A supervised worker can execute a single part of its assigned parent.
    pub part: Option<&'a String>,
    /// A verified file inventory and the credited subset for each per-file command target.
    pub file_cases: Option<&'a BTreeMap<String, crate::command::per_file::Plan>>,
    pub staging: Option<Staging<'a>>,
    /// The run's own folder: logs, reports and tool configs.
    pub dir: &'a Folder,
    pub run_id: &'a str,
    pub observation: Option<&'a Observations>,
    pub cache_artifacts: bool,
    /// Why this run keeps its native Cargo build directory in the checkout.
    pub checkout_builds: Option<&'static str>,
    /// Keep only the cases whose ID holds this text.
    pub filter: Option<&'a Filter>,
    /// Internal selection from the coordinator's sealed Rust job.
    pub subset: Option<&'a CaseSubset>,
    /// A sealed Rust miss may capture cases without a target-level trace.
    pub record_rust_cases: bool,
    pub rust_case_mode: crate::contract::RustCaseMode,
    /// Cases to start first, per target.
    pub priorities: &'a BTreeMap<String, CasePriorities>,
    pub machine: &'a dyn Machine,
    pub case_key: &'a dyn Fn(&str) -> Option<String>,
    pub scratch: &'a crate::folder::Scratch,
    pub build_cache: Result<&'a Path, &'a str>,
    pub go_cache: &'a dyn Fn() -> fastgate_diag::Result<PathBuf>,
    pub prepare_cache: &'a Path,
    pub prepare_cache_leased: bool,
    /// Whether each target's children must run in a guarded slice.
    pub guard: Guard,
    /// Stop admitting work after the first failure the runner can verify.
    pub fail_fast: bool,
    /// Fence other jobs when this worker verifies the first failed case.
    pub close_on_failure: Option<&'a dyn Fn() -> fastgate_diag::Result<()>>,
    /// Build children must respect the grant of this individual queue job.
    pub queue_job: bool,
    /// The most test processes the run asks for.
    pub threads: u32,
}

/// One target's result.
pub struct TargetReport {
    pub name: String,
    pub status: TargetStatus,
    pub cases: Vec<Judged>,
    /// Cases the runner reported as skipped.
    pub skipped: usize,
    pub diagnostics: Vec<Diagnostic>,
    /// The filter matched none of the target's cases and nothing else went wrong.
    pub filter_missed: bool,
    pub tool: Option<String>,
    /// The runner can run one chosen case, so a failure's rerun names it; else a rerun runs the
    /// whole target.
    pub filterable: bool,
    pub wall: Duration,
    pub peak_bytes: Option<u64>,
    pub build_placement: crate::builds::Placement,
    pub build_seed: Vec<String>,
    pub writes: Result<fastgate_process::process::writes::Usage, &'static str>,
    /// What the peak covers: `cgroup slice`, or `none` when no cgroup measured it.
    pub peak_scope: &'static str,
    /// The CPU its processes used and the time none of them ran, when a cgroup measured them.
    pub busy: Option<crate::process::busy::Busy>,
    pub log: PathBuf,
    pub parts: Vec<PartReport>,
    /// In-memory evidence from this exact workload, including failed executions.
    pub observations: Vec<fastgate_observe::Evidence>,
    pub artifacts: Vec<fastgate_observe::ordinary::InputStamp>,
    pub rust_cases: Option<RustCaseRecordings>,
    pub subset: Option<SubsetVerdict>,
}

impl TargetReport {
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
    pub wall: Duration,
    pub log: PathBuf,
    pub mount_changed: bool,
    /// Why the step could not start, when its log cannot say: it has no config, or its log or
    /// its child could not be made.
    pub why: Option<String>,
}

/// A verified plan outcome that allows a run with zero producers to succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoWork {
    EveryChangeIgnored,
}

/// A whole run's result.
pub struct Report {
    pub no_work: Option<NoWork>,
    pub targets: Vec<TargetReport>,
    /// The filter as given, such as `--filter lease`, when the run kept only some cases.
    pub filter: Option<String>,
    pub steps: Vec<StepReport>,
    pub width: u32,
    /// The queue that granted the share, or `none`.
    pub queue: String,
    pub seen: Seen,
    /// Faults of the run itself, such as running with no queue.
    pub diagnostics: Vec<Diagnostic>,
    pub stopped: Option<Stopped>,
}

impl Report {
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

/// Runs every requested target.
pub fn run(
    req: &Request<'_>,
    progress: &mut dyn FnMut(Event<'_>),
) -> fastgate_diag::Result<Report> {
    verify_assignment(req)?;
    if req.staging.is_none() {
        graph::verify_serial_recipe(
            &req.config.graph,
            req.targets,
            req.part.map(String::as_str),
            req.filter,
        )?;
    }
    staging::verify_local_outputs(req)?;
    let _shared_outputs = if req.staging.is_none() && uses_shared_paths(req) {
        if matches!(req.guard, Guard::Off) {
            return Err(guard::unavailable(
                "shared step paths need a recoverable run slice",
            ));
        }
        Some(req.scratch.lock_shared_outputs()?)
    } else {
        None
    };
    // Targets and their prepare steps are serialized in this supervisor.
    let _reaper = fastgate_process::process::reaper::Reaper::start()
        .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    let share = req.machine.reserve(&Need {
        threads: req.threads,
        connections: 0,
    })?;
    let mut diagnostics: Vec<Diagnostic> = no_queue(share.as_ref()).into_iter().collect();
    let watch = watchers::start(owned::install, LoadWatch::start)?;
    let slice = match guarded(req, share.as_ref(), &mut diagnostics) {
        Ok(slice) => slice,
        Err(d) => {
            watch.stop();
            return Err(d);
        }
    };
    let mut done = steps::Done::default();
    let (mut targets, stopped) = match req.staging {
        Some(Staging::Produce { steps, .. }) => {
            done.reports = staging::produce(req, steps, slice.as_ref(), share.as_ref());
            (Vec::new(), None)
        }
        _ => each_target(
            req,
            share.as_ref(),
            slice.as_ref(),
            &watch,
            &mut done,
            progress,
        ),
    };
    owned::hold_if_stopping();
    if req.filter.is_some() {
        spare_filter_misses(&mut targets);
    }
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
    let (queue, width) = (share.queue().to_owned(), share.width());
    drop(share);
    Ok(Report {
        no_work: None,
        targets,
        filter: req.filter.map(|f| kept_filter(req, f)),
        steps: done.reports,
        width,
        queue,
        seen,
        diagnostics,
        stopped,
    })
}

fn verify_assignment(req: &Request<'_>) -> fastgate_diag::Result<()> {
    if req.subset.is_some()
        && (!req.queue_job || req.filter.is_some() || req.part.is_some() || req.targets.len() != 1)
    {
        return Err(guard::unavailable(
            "a Rust subset needs an exact whole-target worker assignment",
        ));
    }
    if let Some(staging) = req.staging {
        return staging.verify(req);
    }
    let Some(part) = req.part else {
        return Ok(());
    };
    let [parent] = req.targets else {
        return Err(assignment_fault(part));
    };
    let id = fastgate_config::JobId::Part {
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
                    .any(|step| {
                        !step.outputs.is_empty()
                            || step.inputs.iter().any(|path| {
                                Path::new(&path.glob).is_absolute()
                                    || path.glob.contains(['*', '?', '[', '{'])
                            })
                    })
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
    let target_args = config.runs.values().flat_map(|run| {
        let argv = match &run.kind {
            fastgate_config::RunKind::Command { argv, .. } => argv.as_slice(),
            fastgate_config::RunKind::PerFile(command) => command.argv.as_slice(),
            fastgate_config::RunKind::Nextest(nextest) => nextest.filter.as_slice(),
            fastgate_config::RunKind::CargoTest(_)
            | fastgate_config::RunKind::Go(_)
            | fastgate_config::RunKind::Parts(_) => &[],
        };
        run.wrap.iter().chain(argv)
    });
    let step_args = config
        .steps
        .values()
        .flat_map(|step| step.wrap.iter().chain(&step.argv));
    let redactor = crate::process::redact::Redactor::from_process_and(vars)
        .with_arguments(target_args.chain(step_args));
    match filter {
        Some(filter) => redactor.with_filter(filter),
        None => redactor,
    }
}

fn kept_filter(req: &Request<'_>, f: &Filter) -> String {
    format!(
        "{} {}",
        f.flag(),
        run_redactor(req.config, req.filter).apply(f.text())
    )
}

/// A step and every part can exchange inputs through private scratch.
fn run_env(
    req: &Request<'_>,
    configured: &BTreeMap<String, String>,
    share: &dyn Share,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<_, _> = share.lease_env().iter().cloned().collect();
    env.extend(configured.clone());
    env.insert(
        "FASTGATE_RUN_DIR".to_owned(),
        req.staging
            .map_or_else(
                || req.scratch.staging(),
                |staging| staging.path().to_path_buf(),
            )
            .to_string_lossy()
            .into_owned(),
    );
    if let Some(staging) = req.staging {
        env.insert("FASTGATE_OUTPUT_GENERATION".into(), staging.lookup().into());
        env.insert(
            "FASTGATE_LOCAL_RUN_DIR".into(),
            req.scratch.staging().to_string_lossy().into_owned(),
        );
    }
    env
}

/// The warning of a run with no machine queue, whose width comes from this machine alone.
fn no_queue(share: &dyn Share) -> Option<Diagnostic> {
    (share.queue() == "none").then(|| {
        Diagnostic::warning(
            &code::NO_QUEUE,
            format!(
                "no machine queue: nothing reserved; width {} from this machine's threads",
                share.width()
            ),
        )
    })
}

/// The run's slice with swap off, or with the guard off none, after making fastgate the reaper of
/// its children's trees. Either way the run's processes are recorded for a signal to stop.
fn guarded(
    req: &Request<'_>,
    share: &dyn Share,
    diagnostics: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<Option<OwnedSlice>> {
    match req.guard {
        Guard::Required => {
            let deadline = client::deadline_after(start_budget(req.config, req.targets))
                .map_err(|e| guard::unavailable(&e.to_string()))?;
            let slice = owned::prepare_slice(|| {
                scope::RunSlice::start_until(req.run_id, share.slice(), deadline, |name| {
                    req.scratch.record_slice(name).map_err(|d| d.cause)
                })
                .map_err(|failure| match failure {
                    scope::StartFailure::Unsubmitted(why) | scope::StartFailure::Retired(why) => {
                        guard::unavailable(&why)
                    }
                    scope::StartFailure::Uncertain(why) => {
                        req.scratch.retain_for_recovery();
                        owned::block_launches();
                        guard::unavailable(&why)
                    }
                })
            })?;
            let evidence = match share
                .hold_unit()
                .map(|hold| {
                    hold(
                        &slice.dir,
                        Some(deadline),
                        crate::machine::ScopeMemory::KillOnOom,
                    )
                })
                .transpose()
            {
                Ok(evidence) => evidence,
                Err(why) => {
                    if slice.stop_until(deadline).is_ok() {
                        owned::release();
                    } else {
                        req.scratch.retain_for_recovery();
                    }
                    return Err(guard::unavailable(&why));
                }
            };
            Ok(Some(OwnedSlice(Some(slice), evidence)))
        }
        Guard::Off => {
            let verified = guard::verify_no_swap()?;
            owned::own(None);
            diagnostics.push(guard::off_warning(&verified));
            Ok(None)
        }
    }
}

/// The first selected target bounds admission and the runner's own guard startup.
pub fn start_budget(config: &Config, targets: &[String]) -> Duration {
    targets
        .first()
        .and_then(|name| config.runs.get(name))
        .map_or(fastgate_config::DEFAULT_TIMEOUT, |run| run.timeout)
}

/// The run's slice, stopped when the run ends on any path.
pub(crate) struct OwnedSlice(Option<scope::RunSlice>, Option<crate::machine::UnitCheck>);

impl OwnedSlice {
    fn close(mut self) -> Result<(), String> {
        let evidence = self.1.take().map_or(Ok(()), |check| check());
        let out = self.0.take().expect("owned slice").stop();
        if out.is_ok() {
            owned::release();
        }
        out.and(evidence)
    }
}

impl std::ops::Deref for OwnedSlice {
    type Target = scope::RunSlice;
    fn deref(&self) -> &scope::RunSlice {
        self.0.as_ref().expect("owned slice")
    }
}

impl Drop for OwnedSlice {
    fn drop(&mut self) {
        if let Some(slice) = self.0.take()
            && slice.stop().is_ok()
        {
            owned::release();
        }
    }
}

/// Runs each target in order, each after the steps it needs. A fault in one target is that
/// target's report. A failing case can stop admission to later targets.
fn each_target(
    req: &Request<'_>,
    share: &dyn Share,
    slice: Option<&OwnedSlice>,
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
) -> (Vec<TargetReport>, Option<Stopped>) {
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
        };
        targets.push(match steps::run_needed(req, run, done, slice, share) {
            Some((step, why)) => steps::blocked(req, name, &step, why.as_deref()),
            None => match &run.kind {
                fastgate_config::RunKind::Parts(names) => {
                    let names = req.part.map_or(names.as_slice(), std::slice::from_ref);
                    parts::run(req, &t, names, watch, done, progress, &mut phase)
                }
                _ => target::run(req, &t, watch, progress, &mut phase).report,
            },
        });
        if let Some(ended) = targets.last() {
            progress(Event::End(name, ended.status));
        }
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

/// The report of a target whose fault stopped it before anything of it ran, judged like any other.
fn faulted(name: &str, log: PathBuf, d: Diagnostic) -> TargetReport {
    let v = crate::verdict::decide(&crate::judge::evidence::Evidence::stopped(name, d));
    TargetReport {
        name: name.to_owned(),
        status: v.status,
        cases: v.cases,
        skipped: v.skipped,
        diagnostics: v.diagnostics,
        filter_missed: v.filter_missed,
        tool: None,
        filterable: false,
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::builds::Placement::Disk("no workload started".into()),
        build_seed: Vec::new(),
        writes: Err("no workload started"),
        peak_scope: "none",
        busy: None,
        log,
        parts: Vec::new(),
        observations: Vec::new(),
        artifacts: Vec::new(),
        rust_cases: None,
        subset: None,
    }
}

#[cfg(test)]
mod spare_tests;
