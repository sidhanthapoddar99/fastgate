//! One target of a run: its folder, log and slice, its runner through the driver, and how its tree
//! ended. A tree that had to be killed, or that could not be seen to end, makes the target not run.

use super::{OwnedSlice, Request, TargetReport, faulted};
use crate::command::CommandRunner;
use crate::contract::RunCtx;
use crate::driver::{self, Driven, Event};
use crate::machine::LoadWatch;
use crate::nextest::NextestRunner;
use crate::process::{Launcher, Retire};
use crate::verdict::TargetStatus;
use fast_gate_config::Run;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::path::Path;
use std::time::Instant;

/// One target as the run hands it over.
pub struct In<'a> {
    pub name: &'a str,
    pub run: &'a Run,
    pub index: usize,
    pub width: u32,
    pub slice: Option<&'a OwnedSlice>,
}

/// Runs one target. Every fault becomes the target's own result.
pub fn run(
    req: &Request<'_>,
    t: &In<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
) -> TargetReport {
    let log = req.dir.join(format!("{}.log", t.name));
    let dir = req.dir.join(t.name);
    let launcher = match launcher(req, t, &log, &dir) {
        Ok(l) => l,
        Err(d) => return faulted(t.name, log, *d),
    };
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
    watch.begin_window();
    let started = Instant::now();
    let driven = drive(req, &ctx, watch, progress);
    let (peak_bytes, retire) = launcher.finish();
    let wall = started.elapsed();
    report(t.name, driven, retire, peak_bytes, wall, log)
}

/// The target's report. A tree that did not retire by itself makes the target not run, whatever
/// its cases say, because killed work is never green.
fn report(
    name: &str,
    driven: Driven,
    retire: Retire,
    peak_bytes: Option<u64>,
    wall: std::time::Duration,
    log: std::path::PathBuf,
) -> TargetReport {
    let mut verdict = driven.verdict;
    if let Some(d) = retire_fault(name, retire) {
        verdict.diagnostics.push(d);
        verdict.status = worse(verdict.status, TargetStatus::NotRun);
    }
    TargetReport {
        name: name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        tool: driven.tool,
        filterable: driven.filterable,
        wall,
        peak_scope: if peak_bytes.is_some() {
            "cgroup slice"
        } else {
            "none"
        },
        peak_bytes,
        log,
    }
}

/// The target's folder, made, and the launcher that starts its children in its own slice.
fn launcher(
    req: &Request<'_>,
    t: &In<'_>,
    log: &Path,
    dir: &Path,
) -> fast_gate_diag::Result<Launcher> {
    std::fs::create_dir_all(dir).map_err(|e| {
        Box::new(Diagnostic::error(
            &code::CANNOT_START,
            format!("{} could not be created: {e}", dir.display()),
        ))
    })?;
    let slice = t.slice.map(|s| s.target(t.index));
    Launcher::new(req.root, &t.run.wrap, &t.run.env, log, slice)
}

fn drive(
    req: &Request<'_>,
    ctx: &RunCtx<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    let over_full = || watch.window().over_full;
    if let Some(r) = NextestRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, req.filter, &over_full, progress)
    } else if let Some(r) = CommandRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, req.filter, &over_full, progress)
    } else {
        let d = Diagnostic::error(
            &fast_gate_diag::codes::cli::INTERNAL,
            format!("target `{}` has a runner this build cannot run", ctx.target),
        );
        driver::stopped(d, None)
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
    faulted(name, req.dir.join(format!("{name}.log")), d)
}

/// The status of a target whose tree did not retire by itself: a target with a failed case stays
/// failed, because that failure is known whatever else went wrong; any other becomes not run. The
/// retire fault itself is kept beside it and decides the exit.
fn worse(a: TargetStatus, b: TargetStatus) -> TargetStatus {
    if a == TargetStatus::Failed { a } else { b }
}
