//! One target of a run: its folder, log and slice, its runner through the driver, and how its tree
//! ended. A tree that had to be killed, or that could not be seen to end, is a fault in the
//! target's evidence, so the target does not pass.

use super::{OwnedSlice, Phase, Request, TargetReport, around, faulted, parts::StopReason};
use crate::CaseId;
use crate::cargo_test::CargoTestRunner;
use crate::command::CommandRunner;
use crate::contract::{Filter, Listing, RunCtx};
use crate::driver::{self, Driven, Event};
use crate::folder::Folder;
use crate::judge::evidence::{Evidence, Pressure};
use crate::judge::mask;
use crate::machine::LoadWatch;
use crate::nextest::{NextestRunner, Schedule};
use crate::process::{Launcher, Retire};
use crate::verdict;
use crate::verdict::TargetStatus;
use fast_gate_config::Run;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::time::Instant;

/// One target as the run hands it over.
#[derive(Clone, Copy)]
pub struct In<'a> {
    pub name: &'a str,
    pub run: &'a Run,
    pub index: usize,
    pub share: &'a dyn crate::machine::Share,
    pub slice: Option<&'a OwnedSlice>,
    pub dir: &'a Folder,
    pub filter: Option<&'a Filter>,
    pub part: Option<Part<'a>>,
}

#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    pub parent: &'a str,
    pub index: usize,
}

pub(super) struct Leaf {
    pub report: TargetReport,
    pub outcome: Outcome,
}

pub(super) enum Outcome {
    Passed,
    Filtered,
    Failed(StopReason),
}

enum Build {
    Judged,
    Failed,
}

impl Leaf {
    pub fn blocked(report: TargetReport) -> Self {
        Self {
            report,
            outcome: Outcome::Failed(StopReason::CouldNotRun),
        }
    }
}

fn outcome(pass: &Pass) -> Outcome {
    match &pass.verdict {
        v if v.filter_missed => Outcome::Filtered,
        v if v.status == TargetStatus::Passed => Outcome::Passed,
        v if v.status == TargetStatus::Failed => Outcome::Failed(match pass.build {
            Build::Judged => StopReason::CaseFailure,
            Build::Failed => StopReason::BuildFailure,
        }),
        _ => Outcome::Failed(StopReason::CouldNotRun),
    }
}

/// Runs one target. Every fault becomes part of the target's evidence, judged once its tree has
/// retired.
pub(super) fn run(
    req: &Request<'_>,
    t: &In<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> Leaf {
    let log_name = format!("{}.log", t.name);
    let log = t.dir.path().join(&log_name);
    let (folder, launcher) = match launcher(req, t, &log_name) {
        Ok(made) => made,
        Err(d) => return Leaf::blocked(faulted(t.name, log, *d)),
    };
    let none = Vec::new();
    let ctx = RunCtx {
        root: req.root,
        target: t.name,
        run: t.run,
        folder: &folder,
        scratch: req.scratch,
        width: t.share.width(),
        priorities: req.priorities.get(t.name).unwrap_or(&none),
        launcher: &launcher,
    };
    progress(Event::Start(t.name));
    let started = Instant::now();
    let schedule = if req.fail_fast {
        Schedule::FailFast
    } else {
        Schedule::Full
    };
    let mut pass = judged(&ctx, watch, t.filter, schedule, phase, progress);
    if req.fail_fast {
        around::after(&ctx, watch, t.filter, &mut pass, phase, progress);
        around::mask(phase, &ctx);
    }
    let key = |raw: &str| match t.part {
        Some(_) => (req.case_key)(&super::parts::case_name(t.name, raw)),
        None => (req.case_key)(raw),
    };
    let outcome = outcome(&pass);
    let verdict = mask::shown(pass.verdict, &|s| launcher.redact(s), &key);
    let peak_bytes = pass.peak_bytes;
    let report = TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
        tool: pass.tool,
        filterable: pass.filterable,
        wall: started.elapsed(),
        peak_scope: if peak_bytes.is_some() {
            "cgroup slice"
        } else {
            "none"
        },
        peak_bytes,
        log,
        parts: Vec::new(),
        observations: launcher.observation().into_iter().collect(),
    };
    Leaf { report, outcome }
}

pub(super) struct Pass {
    pub verdict: verdict::Verdict,
    pub first_failed: Option<CaseId>,
    tool: Option<String>,
    filterable: bool,
    pub peak_bytes: Option<u64>,
    build: Build,
}

/// Judges one pass after its producers drained, while the target still owns its guard.
pub(super) fn judged(
    ctx: &RunCtx<'_>,
    watch: &LoadWatch,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Pass {
    watch.begin_window();
    let driven = drive(ctx, filter, schedule, phase, progress);
    let finished = ctx.launcher.finish();
    let mut evidence = driven.evidence;
    evidence.pressure = match watch.window().pressure() {
        Ok(over_full) => Pressure::Measured(over_full),
        Err(why) => Pressure::Unread(Diagnostic::error(
            &code::NOT_RUN,
            format!("target `{}`: {why}", ctx.target),
        )),
    };
    evidence.faults.extend(finished.faults);
    evidence
        .faults
        .extend(retire_fault(ctx.target, finished.retire));
    let verdict = verdict::decide(&evidence);
    let first_failed = around::first_failed(&evidence, &verdict);
    Pass {
        verdict,
        first_failed,
        tool: driven.tool,
        filterable: driven.filterable,
        peak_bytes: finished.peak_bytes,
        build: match evidence.selection {
            Listing::Unbuilt(_) => Build::Failed,
            _ if evidence
                .faults
                .iter()
                .any(|d| d.code.id == code::TARGET_FAILED.id) =>
            {
                Build::Failed
            }
            _ => Build::Judged,
        },
    }
}

/// The target's folder, made by this run alone, and the launcher that starts its children in its
/// own slice.
fn launcher(
    req: &Request<'_>,
    t: &In<'_>,
    log_name: &str,
) -> fast_gate_diag::Result<(Folder, Launcher)> {
    let folder = t
        .dir
        .claim_child(t.name)
        .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
    let slice = t.slice.map(|s| match t.part {
        Some(part) => s.part(t.index, part.index),
        None => s.target(t.index),
    });
    let cwd = t.run.cwd.as_deref().unwrap_or(req.root);
    let watched = super::observation::target(req, t)?;
    let env = watched
        .as_ref()
        .and_then(|w| w.environment.clone())
        .unwrap_or_else(|| super::run_env(req, &t.run.env));
    let launcher = Launcher::new(cwd, &t.run.wrap, &env, t.dir, log_name, slice)?
        .with_redactor(super::run_redactor(req.config, req.filter))
        .with_work_check(t.share.work_check())
        .with_unit_evidence(t.share.hold_unit());
    let launcher = match watched {
        Some(watched) => launcher.with_recorder(watched.recorder, watched.environment.is_some()),
        None => launcher,
    };
    Ok((folder, launcher))
}

fn drive(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    schedule: Schedule<'_>,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    if let Some(r) = NextestRunner::of(&ctx.run.kind) {
        driver::drive(&r.scheduled(schedule), ctx, filter, phase, progress)
    } else if let Some(r) = CargoTestRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, filter, phase, progress)
    } else if let Some(r) = CommandRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, filter, phase, progress)
    } else {
        let d = Diagnostic::error(
            &fast_gate_diag::codes::cli::INTERNAL,
            format!("target `{}` has a runner this build cannot run", ctx.target),
        );
        Driven {
            evidence: Evidence::stopped(ctx.target, d),
            tool: None,
            filterable: false,
        }
    }
}

/// The fault of a tree that did not end by itself.
pub fn retire_fault(name: &str, retire: Retire) -> Option<Diagnostic> {
    let what = match retire {
        Retire::Clean => return None,
        Retire::Killed => {
            "processes it left running after its command ended were killed, so its work may be unfinished"
        }
        Retire::Unknown => {
            "processes it left running could not be killed or could not be seen to end"
        }
    };
    Some(Diagnostic::error(
        &code::INTERRUPTED,
        format!("target `{name}`: {what}"),
    ))
}

/// A target the config has no run for, which the caller should never ask for.
pub fn unknown(req: &Request<'_>, name: &str) -> TargetReport {
    let d = Diagnostic::error(
        &fast_gate_diag::codes::cli::INTERNAL,
        format!("target `{name}` was asked for, but the config has no run for it"),
    );
    faulted(name, req.dir.path().join(format!("{name}.log")), d)
}
