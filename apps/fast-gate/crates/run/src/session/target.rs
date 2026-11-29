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
    if let Err(e) = std::fs::create_dir_all(&dir) {
        let d = Diagnostic::error(
            &code::CANNOT_START,
            format!("{} could not be created: {e}", dir.display()),
        );
        return faulted(t.name, log, d);
    }
    let slice = t.slice.map(|s| s.target(t.index));
    let launcher = match Launcher::new(req.root, &t.run.wrap, &t.run.env, &log, slice) {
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
    let mut verdict = driven.verdict;
    if let Some(d) = retire_fault(t.name, retire) {
        verdict.diagnostics.push(d);
        verdict.status = worse(verdict.status, TargetStatus::NotRun);
    }
    TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        tool: driven.tool,
        filterable: driven.filterable,
        wall: started.elapsed(),
        peak_scope: if peak_bytes.is_some() {
            "cgroup slice"
        } else {
            "none"
        },
        peak_bytes,
        log,
    }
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

/// A failed status beats a pass, and "not run" beats both, because the exit follows the worst.
fn worse(a: TargetStatus, b: TargetStatus) -> TargetStatus {
    if a == TargetStatus::Failed { a } else { b }
}
