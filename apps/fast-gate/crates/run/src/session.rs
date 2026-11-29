//! One run of several targets: the share of the machine taken before any prepare and held until
//! every process tree retired, the steps run once each before the targets that need them, then
//! each target in turn at the run's full width.

use crate::case::CaseId;
use crate::command::CommandRunner;
use crate::contract::{RunCtx, Runner};
use crate::driver::{self, Driven, Event};
use crate::guard::{self, Guard};
use crate::machine::{LoadWatch, Machine, Need, Seen};
use crate::nextest::NextestRunner;
use crate::process::{Launcher, scope};
use crate::verdict::{Judged, TargetStatus, Verdict};
use fast_gate_config::{Config, Run};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What a run is asked to do.
pub struct Request<'a> {
    pub root: &'a Path,
    pub config: &'a Config,
    /// The targets to run, in order.
    pub targets: &'a [String],
    /// The run's own folder: logs, reports and tool configs.
    pub dir: &'a Path,
    pub run_id: &'a str,
    /// Keep only the cases whose ID holds this text.
    pub filter: Option<&'a str>,
    /// Cases to start first, per target.
    pub priorities: &'a BTreeMap<String, Vec<(CaseId, i32)>>,
    pub machine: &'a dyn Machine,
    /// Whether each target's children must run in a guarded slice.
    pub guard: Guard,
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
    pub tool: Option<String>,
    pub wall: Duration,
    pub peak_bytes: Option<u64>,
    /// What the peak covers: `cgroup slice`, or `none` when no cgroup measured it.
    pub peak_scope: &'static str,
    pub log: PathBuf,
}

/// One step's result.
pub struct StepReport {
    pub name: String,
    pub passed: bool,
    pub wall: Duration,
    pub log: PathBuf,
}

/// A whole run's result.
pub struct Report {
    pub targets: Vec<TargetReport>,
    pub steps: Vec<StepReport>,
    pub width: u32,
    /// The queue that granted the share, or `none`.
    pub queue: String,
    pub seen: Seen,
    /// Faults of the run itself, such as running with no queue.
    pub diagnostics: Vec<Diagnostic>,
}

/// Runs every requested target.
pub fn run(
    req: &Request<'_>,
    progress: &mut dyn FnMut(Event<'_>),
) -> fast_gate_diag::Result<Report> {
    let share = req.machine.reserve(&Need {
        threads: req.threads,
        connections: 0,
    })?;
    let mut diagnostics = Vec::new();
    if share.queue() == "none" {
        diagnostics.push(Diagnostic::warning(
            &code::NO_QUEUE,
            format!(
                "no machine queue: nothing reserved; width {} from this machine's threads",
                share.width()
            ),
        ));
    }
    let scoped = match req.guard {
        Guard::Required => {
            scope::available().map_err(|why| guard::unavailable(&why))?;
            true
        }
        Guard::Off => {
            diagnostics.push(guard::off_warning());
            false
        }
    };
    let watch = LoadWatch::start();
    let mut steps: Vec<StepReport> = Vec::new();
    let mut targets = Vec::new();
    for (i, name) in req.targets.iter().enumerate() {
        let Some(run) = req.config.runs.get(name) else {
            continue;
        };
        let blocked = needed_steps(req, run, &mut steps, scoped)?;
        let report = match blocked {
            Some(step) => blocked_report(req, name, &step),
            None => {
                let ctx_in = TargetIn {
                    name,
                    run,
                    index: i,
                    width: share.width(),
                    scoped,
                };
                target(req, &ctx_in, &watch, progress)?
            }
        };
        targets.push(report);
    }
    let seen = watch.stop();
    if scoped {
        scope::stop_all(&made_slices(req, steps.len()));
    }
    let queue = share.queue().to_owned();
    let width = share.width();
    drop(share);
    Ok(Report {
        targets,
        steps,
        width,
        queue,
        seen,
        diagnostics,
    })
}

struct TargetIn<'a> {
    name: &'a str,
    run: &'a Run,
    index: usize,
    width: u32,
    scoped: bool,
}

/// The slices this run made: one per target that started, one per step that ran.
fn made_slices(req: &Request<'_>, steps: usize) -> Vec<String> {
    let targets = 0..req.targets.len();
    let steps = (0..steps).map(|n| 1000 + n);
    targets
        .chain(steps)
        .map(|i| scope::Slice::new(req.run_id, i))
        .filter_map(|mut s| s.locate().is_some().then_some(s.name))
        .collect()
}

fn target(
    req: &Request<'_>,
    t: &TargetIn<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
) -> fast_gate_diag::Result<TargetReport> {
    let dir = req.dir.join(t.name);
    std::fs::create_dir_all(&dir).map_err(|e| io_error(&dir, &e))?;
    let log = req.dir.join(format!("{}.log", t.name));
    let slice = t.scoped.then(|| scope::Slice::new(req.run_id, t.index));
    let launcher = Launcher::new(req.root, &t.run.wrap, &t.run.env, &log, slice)?;
    let none = Vec::new();
    let ctx = RunCtx {
        root: req.root,
        target: t.name,
        run: t.run,
        dir: &dir,
        width: t.width,
        priorities: req.priorities.get(t.name).unwrap_or(&none),
        launcher: &launcher,
    };
    progress(Event::Start(t.name));
    let started = Instant::now();
    let over_full = || watch.seen().over_full;
    let driven = if let Some(r) = NextestRunner::of(&t.run.kind) {
        drive(&r, &ctx, req.filter, &over_full, progress)
    } else if let Some(r) = CommandRunner::of(&t.run.kind) {
        drive(&r, &ctx, req.filter, &over_full, progress)
    } else {
        unreachable_kind(t.name)
    };
    let (peak_bytes, retired) = launcher.finish();
    let mut verdict = driven.verdict;
    if !retired {
        verdict.diagnostics.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!(
                "target `{}`: its process tree did not exit, and was killed",
                t.name
            ),
        ));
        verdict.status = worse(verdict.status, TargetStatus::NotRun);
    }
    Ok(TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        tool: driven.tool,
        wall: started.elapsed(),
        peak_bytes,
        peak_scope: if launcher.scoped() {
            "cgroup slice"
        } else {
            "none"
        },
        log,
    })
}

fn drive<R: Runner>(
    r: &R,
    ctx: &RunCtx<'_>,
    filter: Option<&str>,
    over_full: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    driver::drive(r, ctx, filter, over_full, progress)
}

fn unreachable_kind(name: &str) -> Driven {
    Driven {
        verdict: Verdict {
            cases: Vec::new(),
            skipped: 0,
            status: TargetStatus::NotRun,
            diagnostics: vec![Diagnostic::error(
                &fast_gate_diag::codes::cli::INTERNAL,
                format!("target `{name}` has a runner this build cannot run"),
            )],
        },
        tool: None,
    }
}

/// A failed status beats a pass, and "not run" beats both, because the exit follows the worst.
fn worse(a: TargetStatus, b: TargetStatus) -> TargetStatus {
    if a == TargetStatus::Failed { a } else { b }
}

/// Runs each step `run` needs that has not run yet. The name of a step that failed, now or
/// earlier, when the target cannot run.
fn needed_steps(
    req: &Request<'_>,
    run: &Run,
    done: &mut Vec<StepReport>,
    scoped: bool,
) -> fast_gate_diag::Result<Option<String>> {
    for name in &run.needs {
        if let Some(prev) = done.iter().find(|s| &s.name == name) {
            if !prev.passed {
                return Ok(Some(name.clone()));
            }
            continue;
        }
        let Some(step) = req.config.steps.get(name) else {
            return Ok(Some(name.clone()));
        };
        let log = req.dir.join(format!("step-{name}.log"));
        let slice = scoped.then(|| scope::Slice::new(req.run_id, 1000 + done.len()));
        let launcher = Launcher::new(req.root, &step.wrap, &step.env, &log, slice)?;
        let ended = launcher.run(&step.argv, &[], Some(step.timeout), &mut |_| true);
        let _ = launcher.finish();
        let (passed, wall) = match ended {
            Ok(e) => (e.exit == Some(0) && !e.killed, e.wall),
            Err(d) => {
                launcher.note(&d.to_string());
                (false, Duration::ZERO)
            }
        };
        done.push(StepReport {
            name: name.clone(),
            passed,
            wall,
            log,
        });
        if !passed {
            return Ok(Some(name.clone()));
        }
    }
    Ok(None)
}

fn blocked_report(req: &Request<'_>, name: &str, step: &str) -> TargetReport {
    let log = req.dir.join(format!("step-{step}.log"));
    TargetReport {
        name: name.to_owned(),
        status: TargetStatus::NotRun,
        cases: Vec::new(),
        skipped: 0,
        diagnostics: vec![Diagnostic::error(
            &code::STEP_FAILED,
            format!(
                "target `{name}` did not run: step `{step}` failed; see {}",
                log.display()
            ),
        )],
        tool: None,
        wall: Duration::ZERO,
        peak_bytes: None,
        peak_scope: "none",
        log,
    }
}

/// The steps any of `targets` needs, for a plan.
pub fn steps_of(config: &Config, targets: &[String]) -> BTreeSet<String> {
    targets
        .iter()
        .filter_map(|t| config.runs.get(t))
        .flat_map(|r| r.needs.iter().cloned())
        .collect()
}

fn io_error(path: &Path, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("{} could not be created: {e}", path.display()),
    ))
}
