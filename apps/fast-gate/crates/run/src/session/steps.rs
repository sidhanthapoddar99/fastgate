//! The steps a target needs, each run at most once per run, before the first target that needs it.
//! A step passes only when its command exits 0 inside its time limit and its whole tree ends by
//! itself, because a target that reads a step's output must not start while the step still writes.

use super::{OwnedSlice, Request, StepReport, TargetReport, faulted, target};
use crate::process::{Launcher, Retire};
use fast_gate_config::{Config, Run};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeSet;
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
fn log_of(req: &Request<'_>, step: &str) -> PathBuf {
    req.dir.join(format!("step.{step}.log"))
}

/// Runs each step `run` needs that has not run yet. The name of a step that failed, now or
/// earlier, when the target cannot run.
pub fn run_needed(
    req: &Request<'_>,
    run: &Run,
    done: &mut Done,
    slice: Option<&OwnedSlice>,
) -> Option<String> {
    for name in &run.needs {
        if let Some(prev) = done.reports.iter().find(|s| &s.name == name) {
            if !prev.passed {
                return Some(name.clone());
            }
            continue;
        }
        let index = FIRST_STEP_SLICE + done.reports.len();
        let report = one(req, name, slice.map(|s| s.target(index)));
        let passed = report.passed;
        done.reports.push(report);
        if !passed {
            return Some(name.clone());
        }
    }
    None
}

fn one(req: &Request<'_>, name: &str, slice: Option<crate::process::scope::Slice>) -> StepReport {
    let log = log_of(req, name);
    let failed = |log: PathBuf| StepReport {
        name: name.to_owned(),
        passed: false,
        wall: Duration::ZERO,
        log,
    };
    let Some(step) = req.config.steps.get(name) else {
        return failed(log);
    };
    let launcher = match Launcher::new(req.root, &step.wrap, &step.env, &log, slice) {
        Ok(l) => l,
        Err(_) => return failed(log),
    };
    let ended = launcher.run(&step.argv, &[], Some(step.timeout), &mut |_| true);
    let (_, retire) = launcher.finish();
    if let Some(d) = target::retire_fault(&format!("step.{name}"), retire) {
        launcher.note(&d.to_string());
    }
    match ended {
        Ok(e) => StepReport {
            name: name.to_owned(),
            passed: e.exit == Some(0) && !e.killed && retire == Retire::Clean,
            wall: e.wall,
            log,
        },
        Err(d) => {
            launcher.note(&d.to_string());
            failed(log)
        }
    }
}

/// The result of a target whose step failed.
pub fn blocked(req: &Request<'_>, name: &str, step: &str) -> TargetReport {
    let log = log_of(req, step);
    let d = Diagnostic::error(
        &code::STEP_FAILED,
        format!(
            "target `{name}` did not run: step `{step}` failed; see {}",
            log.display()
        ),
    );
    faulted(name, log, d)
}

/// The steps any of `targets` needs, for a plan.
pub fn steps_of(config: &Config, targets: &[String]) -> BTreeSet<String> {
    targets
        .iter()
        .filter_map(|t| config.runs.get(t))
        .flat_map(|r| r.needs.iter().cloned())
        .collect()
}
