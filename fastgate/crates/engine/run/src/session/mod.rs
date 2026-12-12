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
pub mod graph;
mod parts;
mod per_file;
mod steps;
mod target;
mod watchers;

pub use fail_fast::{CaseOutcome, Move, NativeStop, Phase, Stopped, TargetCompletion};
pub use parts::{PartReport, StopReason};

use crate::contract::{BuilderCompiler, CasePriority, Filter};
use crate::driver::Event;
use crate::folder::Folder;
use crate::machine::{LoadWatch, Machine, Need, Seen, Share};
use crate::verdict::{Judged, TargetStatus};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::guard::{self, Guard};
use fastgate_exec::process::owned;
use fastgate_workspace::config::Config;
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
    /// Cases to start first, per target.
    pub priorities: &'a BTreeMap<String, Vec<CasePriority>>,
    pub machine: &'a dyn Machine,
    pub case_key: &'a dyn Fn(&str) -> Option<String>,
    pub scratch: &'a fastgate_exec::scratch::Scratch,
    pub build_cache: Result<&'a Path, &'a str>,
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
    /// Whether another worker of this run may store a pass from a build this one makes, so a
    /// builder that stores none itself still names its compiler.
    pub shares_passes: bool,
}

/// One target's result.
pub struct TargetReport {
    pub name: String,
    pub status: TargetStatus,
    pub cases: Vec<Judged>,
    pub reused: Option<ReusedPass>,
    /// Cases the runner reported as skipped.
    pub skipped: usize,
    pub diagnostics: Vec<Diagnostic>,
    /// The filter matched none of the target's cases and nothing else went wrong.
    pub filter_missed: bool,
    pub tool: Option<String>,
    /// The runner can run one chosen case, so a failure's rerun names it; else a rerun runs the
    /// whole target.
    pub filterable: bool,
    /// How the runner built the tests it ran, when it names one, such as Rust's `group` or
    /// `alone` features. `None` when nothing was built or the runner has one way to build.
    pub build_mode: Option<&'static str>,
    /// Present when the target used a build another target of the run made.
    pub shared_build: Option<crate::contract::SharedBuild>,
    /// The test executables the runner built and ran, as each was when its build ended.
    pub binaries: Vec<crate::contract::BuiltBinary>,
    pub wall: Duration,
    pub peak_bytes: Option<u64>,
    pub build_placement: crate::placement::Placement,
    pub writes: Result<fastgate_exec::process::writes::Usage, &'static str>,
    /// What the peak covers, as this host measures it, or `none` when nothing measured it.
    pub peak_scope: &'static str,
    /// How a memory limit acted on the target's unit, when the unit's backend names its limits in
    /// a report. No backend a shipped build picks names them, so every target report leaves it
    /// out, and the isolation layer's tests fail once a shipped backend starts to.
    pub memory_note: Option<String>,
    /// The CPU its processes used and the time none of them ran, when a cgroup measured them.
    pub busy: Option<crate::process::busy::Busy>,
    /// Where its time went: build calls, test processes and lock waits, as its runner timed them.
    pub phases: crate::process::Phases,
    pub log: PathBuf,
    pub parts: Vec<PartReport>,
}

#[derive(serde::Serialize)]
pub struct ReusedPass {
    pub origin: String,
    pub passed: usize,
}

pub trait VerdictCache {
    /// Whether the target's declaration permits verdict reuse for this invocation.
    fn permits(&self, target: &str) -> bool;

    fn lookup(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
    ) -> Option<(ReusedPass, usize)>;

    /// The compiler version report already read when snapshotting `target` before it runs, if any.
    fn compiler_answer(&self, _target: &str) -> Option<&str> {
        None
    }

    /// Snapshots every eligible target before a multi-target serial run starts its first target.
    fn prepare_starting_snapshots(&mut self, _asked: &[(String, BTreeMap<String, String>)]) {}

    /// A target of a multi-target serial run ran its commands, which may have changed a tool that
    /// the next target's key names.
    fn commands_ran(&mut self) {}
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
    /// What the report says about the limits of the unit the run's share holds, when its
    /// backend names them.
    pub limits: Option<fastgate_exec::capabilities::Described>,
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
    run_with_verdict_cache(req, progress, None)
}

pub fn run_with_verdict_cache(
    req: &Request<'_>,
    progress: &mut dyn FnMut(Event<'_>),
    cache: Option<&mut dyn VerdictCache>,
) -> fastgate_diag::Result<Report> {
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
    // Targets and their prepare steps are serialized in this supervisor.
    let _adopting =
        owned::adopt_orphans().map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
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
    // Where the run makes no unit of its own, the lease's unit holds its targets.
    let homes = slice.as_ref().or_else(|| share.unit());
    let (mut targets, stopped) = each_target(
        req,
        share.as_ref(),
        homes,
        &watch,
        &mut done,
        progress,
        cache,
    );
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
    let limits = share
        .unit()
        .and_then(fastgate_exec::isolation::Unit::limits);
    drop(share);
    Ok(Report {
        no_work: None,
        targets,
        filter: req.filter.map(|f| kept_filter(req.config, f)),
        steps: done.reports,
        width,
        queue,
        seen,
        diagnostics,
        stopped,
        limits,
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
    let target_args = config
        .runs
        .values()
        .flat_map(|run| run.wrap.iter().chain(run.kind.arguments()));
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

/// The filter as records keep it: its flag and its text, without the secrets the run knows.
pub fn kept_filter(config: &Config, f: &Filter) -> String {
    format!(
        "{} {}",
        f.flag(),
        run_redactor(config, Some(f)).apply(f.text())
    )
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

/// The first selected target bounds admission and the runner's own guard startup.
pub fn start_budget(config: &Config, targets: &[String]) -> Duration {
    targets
        .first()
        .and_then(|name| config.runs.get(name))
        .map_or(fastgate_workspace::config::DEFAULT_TIMEOUT, |run| {
            run.timeout
        })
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
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    mut cache: Option<&mut dyn VerdictCache>,
) -> (Vec<TargetReport>, Option<Stopped>) {
    let mut shares_passes = req.shares_passes;
    if req.targets.len() > 1
        && req.filter.is_none()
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
        targets.push(match steps::run_needed(req, run, done, slice, share) {
            Some((step, why)) => steps::blocked(req, name, &step, why.as_deref()),
            None => match &run.kind {
                fastgate_workspace::config::RunKind::Parts(names) => {
                    let names = req.part.map_or(names.as_slice(), std::slice::from_ref);
                    parts::run(req, &t, names, watch, done, progress, &mut phase)
                }
                _ => run_target(req, &t, watch, progress, &mut phase, cache.as_deref_mut()),
            },
        });
        if let Some(ended) = targets.last() {
            progress(Event::End(name, ended.status));
            if ended.reused.is_none()
                && let Some(cache) = cache.as_deref_mut()
            {
                cache.commands_ran();
            }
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

fn run_target(
    req: &Request<'_>,
    t: &target::In<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
    cache: Option<&mut (dyn VerdictCache + '_)>,
) -> TargetReport {
    let drop_lc_all = environment::drops_fixed_locale(&t.run.env, &req.config.pass_env);
    if req.config.strict_env {
        let cwd = t.run.cwd.as_deref().unwrap_or(req.root);
        let env = match environment::strict(
            cwd,
            t.environment(req),
            &req.config.pass_env,
            req.languages.inherited_env(),
            drop_lc_all,
        ) {
            Ok(env) => env,
            Err(d) => return faulted(t.name, t.dir.path().join(format!("{}.log", t.name)), *d),
        };
        let mut builder_compiler = t.compiler;
        if let Some(cache) = cache.filter(|cache| verdict_eligible(req, t, &**cache)) {
            if let Some(reused) = reuse(req, t, cache, &env) {
                return reused;
            }
            if let Some(answer) = cache.compiler_answer(t.name) {
                builder_compiler = BuilderCompiler::Known(answer);
            }
        }
        return target::run(req, t, watch, progress, phase, Some(env), builder_compiler).report;
    }
    let Some(cache) = cache.filter(|cache| verdict_eligible(req, t, &**cache)) else {
        return target::run(req, t, watch, progress, phase, None, t.compiler).report;
    };
    // A Rust target keeps fastgate's environment, so reuse never changes what its tests see; its
    // key holds every variable instead. A command target runs in an isolated one.
    if matches!(t.run.kind, fastgate_workspace::config::RunKind::Rust(_)) {
        let Some(env) = kept_environment(t.environment(req), &t.run.env, &req.config.pass_env)
        else {
            return target::run(req, t, watch, progress, phase, None, t.compiler).report;
        };
        return reuse(req, t, cache, &env).unwrap_or_else(|| {
            let compiler = cache
                .compiler_answer(t.name)
                .map_or(t.compiler, BuilderCompiler::Known);
            target::run(req, t, watch, progress, phase, None, compiler).report
        });
    }
    let cwd = t.run.cwd.as_deref().unwrap_or(req.root);
    let env = match environment::isolate(
        cwd,
        t.environment(req),
        &req.config.pass_env,
        req.languages.inherited_env(),
        drop_lc_all,
    ) {
        Ok(env) => env,
        Err(d) => return faulted(t.name, t.dir.path().join(format!("{}.log", t.name)), *d),
    };
    reuse(req, t, cache, &env).unwrap_or_else(|| {
        target::run(
            req,
            t,
            watch,
            progress,
            phase,
            Some(env),
            BuilderCompiler::Skip,
        )
        .report
    })
}

fn serial_snapshot_asked(
    req: &Request<'_>,
    share: &dyn Share,
    slice: Option<&RunUnit>,
    cache: &dyn VerdictCache,
) -> Vec<(String, BTreeMap<String, String>)> {
    req.targets
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let run = req.config.runs.get(name)?;
            if !matches!(run.kind, fastgate_workspace::config::RunKind::Rust(_)) {
                return None;
            }
            let t = target::In {
                name,
                run,
                index,
                share,
                slice,
                dir: req.dir,
                filter: req.filter,
                part: None,
                compiler: BuilderCompiler::Skip,
            };
            if !verdict_eligible(req, &t, cache) {
                return None;
            }
            let env = if req.config.strict_env {
                let cwd = run.cwd.as_deref().unwrap_or(req.root);
                strict_environment(
                    cwd,
                    t.environment(req),
                    &run.env,
                    &req.config.pass_env,
                    req.languages.inherited_env(),
                )
                .ok()?
            } else {
                kept_environment(t.environment(req), &run.env, &req.config.pass_env)?
            };
            Some((name.clone(), env))
        })
        .collect()
}

fn verdict_eligible(req: &Request<'_>, t: &target::In<'_>, cache: &dyn VerdictCache) -> bool {
    req.filter.is_none()
        && req.part.is_none()
        && !req.scoped.contains_key(t.name)
        && may_reuse(t.name, t.run, cache)
}

/// Whether the whole target `name`, run as `run`, may reuse a verified pass: it needs no step,
/// nothing wraps it or its cases, its runner proves a whole-target pass and `cache` permits it.
/// A run that keeps only some cases or a part of the target, or a narrowed Rust scope, reuses
/// nothing, whatever this says.
pub fn may_reuse(
    name: &str,
    run: &fastgate_workspace::config::Run,
    cache: &dyn VerdictCache,
) -> bool {
    run.needs.is_empty()
        && run.wrap.is_empty()
        && match &run.kind {
            fastgate_workspace::config::RunKind::Command { junit, .. } => *junit,
            fastgate_workspace::config::RunKind::Rust(rust) => rust.case_wrap.is_empty(),
            _ => false,
        }
        && cache.permits(name)
}

fn reuse(
    req: &Request<'_>,
    t: &target::In<'_>,
    cache: &mut dyn VerdictCache,
    env: &BTreeMap<String, String>,
) -> Option<TargetReport> {
    let (reused, skipped) = cache.lookup(t.name, env)?;
    reused_report(req.dir, t.name, reused, skipped)
}

/// The environment a Rust target that keeps fastgate's own runs with, as its reuse is keyed:
/// fastgate's variables under `configured`, the lease's and the target's own. Drops fastgate's
/// fixed `LC_ALL` when `target_env` sets another locale variable without setting `LC_ALL` and
/// `pass_env` does not list `LC_ALL`.
/// `None` when a variable is not UTF-8, because such a value cannot be keyed.
pub fn kept_environment(
    configured: BTreeMap<String, String>,
    target_env: &BTreeMap<String, String>,
    pass_env: &[String],
) -> Option<BTreeMap<String, String>> {
    environment::inherited(
        configured,
        environment::drops_fixed_locale(target_env, pass_env),
    )
}

/// The environment a target runs with and is keyed by when strict mode (`[cache] env-mode =
/// "strict"`) is enabled: the built-in tool list, language-carried variables, `pass_env`, and
/// `configured`.
pub fn strict_environment<'a>(
    cwd: &Path,
    configured: BTreeMap<String, String>,
    target_env: &BTreeMap<String, String>,
    pass_env: &[String],
    languages: impl Iterator<Item = &'a str>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    environment::strict(
        cwd,
        configured,
        pass_env,
        languages,
        environment::drops_fixed_locale(target_env, pass_env),
    )
}

/// The report of `name`, which reuses a verified pass, after its log in `dir` names the run the
/// pass came from. `None` when the log cannot be written, so the target runs fresh instead.
pub fn reused_report(
    dir: &Folder,
    name: &str,
    reused: ReusedPass,
    skipped: usize,
) -> Option<TargetReport> {
    let log = format!("{name}.log");
    dir.replace(
        &log,
        format!("Reused pass from run {}\n", reused.origin).as_bytes(),
    )
    .ok()?;
    Some(TargetReport {
        name: name.into(),
        status: TargetStatus::Passed,
        cases: Vec::new(),
        reused: Some(reused),
        skipped,
        diagnostics: Vec::new(),
        filter_missed: false,
        tool: None,
        filterable: false,
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::placement::Placement::Disk("reused verdict".into()),
        memory_note: None,
        writes: Err("reused verdict"),
        peak_scope: "none",
        busy: None,
        phases: Default::default(),
        log: dir.path().join(log),
        parts: Vec::new(),
    })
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
        reused: None,
        skipped: v.skipped,
        diagnostics: v.diagnostics,
        filter_missed: v.filter_missed,
        tool: None,
        filterable: false,
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::placement::Placement::Disk("no workload started".into()),
        memory_note: None,
        writes: Err("no workload started"),
        peak_scope: "none",
        busy: None,
        phases: Default::default(),
        log,
        parts: Vec::new(),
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
