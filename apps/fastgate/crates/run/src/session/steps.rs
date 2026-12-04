//! The steps a target needs, each run at most once per run, before the first target that needs it.
//! A step passes only when its command exits 0 inside its time limit and its whole tree ends by
//! itself, because a target that reads a step's output must not start while the step still writes.

use super::{OwnedSlice, Request, StepReport, TargetReport, faulted, target};
use crate::case::CaseId;
use crate::command::whole_end;
use crate::contract::Listing;
use crate::judge::evidence::Evidence;
use crate::process::{Ended, Launcher};
use crate::verdict::{self, TargetStatus};
use fastgate_config::Run;
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use std::path::PathBuf;
use std::time::Duration;

/// The slices of steps are numbered from here, after any target's.
const FIRST_STEP_SLICE: usize = 1000;

/// The steps that ran so far.
#[derive(Default)]
pub struct Done {
    pub reports: Vec<StepReport>,
}

/// A step's log. A target name holds no `.`, so no target's log or folder can take this name.
fn log_name(step: &str) -> String {
    format!("step.{step}.log")
}

/// Runs each step `run` needs that has not run yet. The name of a step that failed, now or
/// earlier, when the target cannot run.
pub fn run_needed(
    req: &Request<'_>,
    run: &Run,
    done: &mut Done,
    slice: Option<&OwnedSlice>,
    share: &dyn crate::machine::Share,
) -> Option<(String, Option<String>)> {
    for name in &run.needs {
        if let Some(prev) = done.reports.iter().find(|s| &s.name == name) {
            if !prev.passed {
                return Some((name.clone(), prev.why.clone()));
            }
            continue;
        }
        if !run_one(req, name, done, slice, share) {
            let why = done.reports.last().and_then(|report| report.why.clone());
            return Some((name.clone(), why));
        }
    }
    verify_needed(req, run).map(|(name, why)| (name, Some(why)))
}

fn run_one(
    req: &Request<'_>,
    name: &str,
    done: &mut Done,
    slice: Option<&OwnedSlice>,
    share: &dyn crate::machine::Share,
) -> bool {
    let index = FIRST_STEP_SLICE + done.reports.len();
    let report = one(req, name, slice.map(|s| s.target(index)), share);
    let passed = report.passed;
    done.reports.push(report);
    passed
}

/// Check the prepared paths again before a consumer uses them.
pub(super) fn verify_needed(req: &Request<'_>, run: &Run) -> Option<(String, String)> {
    run.needs.iter().find_map(|name| {
        let step = req.config.steps.get(name)?;
        req.config
            .verify_step_paths(req.root, step)
            .err()
            .map(|d| (name.clone(), d.to_string()))
    })
}

/// Runs one step, judged as a whole command by the same judge as every target: it passes only
/// when it exits 0 inside its limit, its tree ends by itself and no fault was met.
fn one(
    req: &Request<'_>,
    name: &str,
    slice: Option<crate::process::scope::Slice>,
    share: &dyn crate::machine::Share,
) -> StepReport {
    let log_name = log_name(name);
    let log = req.dir.path().join(&log_name);
    let failed = |log: PathBuf, why: String| StepReport {
        name: name.to_owned(),
        passed: false,
        wall: Duration::ZERO,
        log,
        why: Some(why),
        mount_changed: false,
    };
    let Some(step) = req.config.steps.get(name) else {
        return failed(log, format!("the config has no step `{name}`"));
    };
    if let Err(d) = req.config.verify_step_paths(req.root, step) {
        return failed(log, d.to_string());
    }
    let launcher = match Launcher::new(
        req.root,
        &step.wrap,
        &super::run_env(req, &step.env, share),
        req.dir,
        &log_name,
        slice,
    ) {
        Ok(l) => l
            .with_redactor(super::run_redactor(req.config, req.filter))
            .with_work_check(share.work_check())
            .with_unit_evidence(share.hold_unit()),
        Err(d) => return failed(log, d.cause.clone()),
    };
    let launcher = match super::staging::constrain_prepare(launcher, req, name) {
        Ok(launcher) => launcher,
        Err(diagnostic) => {
            return failed(
                log,
                super::run_redactor(req.config, req.filter).apply(&diagnostic.cause),
            );
        }
    };
    let ended = launcher.run(&step.argv, &[], Some(step.timeout), &mut |_| true);
    let finished = launcher.finish();
    let mount_changed = match launcher.prepare_mount_changed() {
        Ok(changed) => changed,
        Err(why) => return failed(log, why),
    };
    let id = format!("step.{name}");
    let (mut evidence, wall) = match &ended {
        Ok(e) => (whole(&id, e), e.wall),
        Err(d) => (Evidence::stopped(&id, (**d).clone()), Duration::ZERO),
    };
    evidence.faults.extend(finished.faults);
    evidence
        .faults
        .extend(target::retire_fault(&id, finished.retire));
    let verdict = verdict::decide(&evidence);
    for d in verdict
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
    {
        launcher.note(&d.to_string());
    }
    let passed = verdict.status == TargetStatus::Passed;
    let why = if mount_changed {
        Some("the prepare mount tree changed while it was watched".into())
    } else {
        ended.as_ref().err().map(|d| launcher.redact(&d.cause))
    };
    StepReport {
        name: name.to_owned(),
        passed: passed && !mount_changed,
        wall,
        log,
        why,
        mount_changed,
    }
}

/// The evidence of a step that ran: its one whole case.
fn whole(id: &str, ended: &Ended) -> Evidence {
    let selection = Listing::Cases(vec![CaseId(id.to_owned())]);
    Evidence::new(id, selection, Some(whole_end(id, ended)))
}

/// The result of a target whose step failed.
pub fn blocked(req: &Request<'_>, name: &str, step: &str, why: Option<&str>) -> TargetReport {
    let log = req.dir.path().join(log_name(step));
    let told = why.map_or_else(|| format!("see {}", log.display()), str::to_owned);
    let d = Diagnostic::error(
        &code::STEP_FAILED,
        format!("target `{name}` did not run: step `{step}` failed; {told}"),
    );
    faulted(name, log, d)
}
