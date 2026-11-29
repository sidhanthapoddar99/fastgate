//! One target of a run: its folder, log and slice, its runner through the driver, and how its tree
//! ended. A tree that had to be killed, or that could not be seen to end, is a fault in the
//! target's evidence, so the target does not pass.

use super::{OwnedSlice, Request, TargetReport, faulted};
use crate::command::CommandRunner;
use crate::contract::RunCtx;
use crate::driver::{self, Driven, Event};
use crate::folder::Folder;
use crate::judge::evidence::{Evidence, Pressure};
use crate::judge::mask;
use crate::machine::LoadWatch;
use crate::nextest::NextestRunner;
use crate::process::{Launcher, Retire};
use crate::verdict;
use fast_gate_config::Run;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::path::Path;
use std::time::Instant;

/// One target as the run hands it over.
pub struct In<'a> {
    pub name: &'a str,
    pub run: &'a Run,
    pub index: usize,
    pub share: &'a dyn crate::machine::Share,
    pub slice: Option<&'a OwnedSlice>,
}

/// Runs one target. Every fault becomes part of the target's evidence, judged once its tree has
/// retired.
pub fn run(
    req: &Request<'_>,
    t: &In<'_>,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
) -> TargetReport {
    let log = req.dir.join(format!("{}.log", t.name));
    let (folder, launcher) = match launcher(req, t, &log) {
        Ok(made) => made,
        Err(d) => return faulted(t.name, log, *d),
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
    watch.begin_window();
    let started = Instant::now();
    let driven = drive(req, &ctx, progress);
    let finished = launcher.finish();
    let wall = started.elapsed();
    let mut evidence = driven.evidence;
    evidence.pressure = match watch.window().pressure() {
        Ok(over_full) => Pressure::Measured(over_full),
        Err(why) => Pressure::Unread(Diagnostic::error(
            &code::NOT_RUN,
            format!("target `{}`: {why}", t.name),
        )),
    };
    evidence.faults.extend(finished.faults);
    evidence
        .faults
        .extend(retire_fault(t.name, finished.retire));
    let verdict = mask::shown(
        verdict::decide(&evidence),
        &|s| launcher.redact(s),
        req.case_key,
    );
    let peak_bytes = finished.peak_bytes;
    TargetReport {
        name: t.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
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

/// The target's folder, made by this run alone, and the launcher that starts its children in its
/// own slice.
fn launcher(
    req: &Request<'_>,
    t: &In<'_>,
    log: &Path,
) -> fast_gate_diag::Result<(Folder, Launcher)> {
    let folder = Folder::claim(&req.dir.join(t.name))
        .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
    let slice = t.slice.map(|s| s.target(t.index));
    let launcher = Launcher::new(req.root, &t.run.wrap, &t.run.env, log, slice)?
        .with_redactor(super::run_redactor(req.config, req.filter))
        .with_work_check(t.share.work_check())
        .with_unit_evidence(t.share.hold_unit());
    Ok((folder, launcher))
}

fn drive(req: &Request<'_>, ctx: &RunCtx<'_>, progress: &mut dyn FnMut(Event<'_>)) -> Driven {
    if let Some(r) = NextestRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, req.filter, progress)
    } else if let Some(r) = CommandRunner::of(&ctx.run.kind) {
        driver::drive(&r, ctx, req.filter, progress)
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
    faulted(name, req.dir.join(format!("{name}.log")), d)
}
