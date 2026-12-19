//! The steps a target needs, each run at most once per run, before the first target that needs it.
//! A step passes only when its command exits 0 inside its time limit and its whole tree ends by
//! itself, because a target that reads a step's output must not start while the step still writes.

use super::{Request, RunUnit, StepReport, TargetReport, faulted, target};
use crate::case::CaseId;
use crate::command::whole_end;
use crate::contract::Listing;
use crate::judge::evidence::Evidence;
use crate::process::{Ended, Launcher};
use crate::verdict::{self, TargetStatus};
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use fastgate_workspace::config::Run;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The coordinator owns the staging folder until all consumers have retired.
/// Only the authenticated job plan can supply the result to a worker.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Prepared {
    staging: PathBuf,
    serial: bool,
    pub passed: Vec<String>,
    pub failed: Option<(String, Option<String>)>,
}

/// Inputs used to supervise a step in either a local session or its coordinator.
pub struct Preparation<'a> {
    pub root: &'a Path,
    pub config: &'a fastgate_workspace::config::Config,
    pub languages: &'a crate::language::Languages<'a>,
    pub dir: &'a fastgate_base::fs::claimed::Claimed,
    pub staging: PathBuf,
    pub filter: Option<&'a crate::contract::Filter>,
    /// Whether the run stopped, so no further step starts and the one that runs ends at once.
    pub stop: &'a dyn Fn() -> bool,
}

/// The stop of a target's own steps, which end with the target's worker.
fn never() -> bool {
    false
}

impl Request<'_> {
    pub(super) fn staging(&self) -> PathBuf {
        self.prepared
            .filter(|p| p.serial)
            .map_or_else(|| self.scratch.staging(), |p| p.staging.clone())
    }
}

impl Preparation<'_> {
    /// Stop at the first failed prerequisite. Each consumer reports its own blocked state.
    pub fn run(
        self,
        names: &[String],
        share: &dyn crate::machine::Share,
    ) -> (Prepared, Vec<StepReport>) {
        let mut done = Done::default();
        let mut result = Prepared {
            staging: self.staging.clone(),
            serial: false,
            passed: Vec::new(),
            failed: None,
        };
        for name in names {
            if (self.stop)() {
                result.failed = Some((name.clone(), Some(STOPPED.to_owned())));
                break;
            }
            if !run_one(&self, name, &mut done, share.unit(), share) {
                result.failed = Some((
                    name.clone(),
                    done.reports.last().and_then(|r| r.why.clone()),
                ));
                break;
            }
            result.passed.push(name.clone());
        }
        result.serial = !staging::can_copy(&result.staging);
        (result, done.reports)
    }
}

/// Whether the shared steps' processes end, and are shown ended, apart from every other process of
/// the run: each step has a slice of its own in `unit`, or the platform starts each producer in a
/// process group or Job of its own. Where neither holds, a step's kill and the check that its tree
/// ended reach every process of the run, so nothing may run beside the steps.
pub fn run_apart(unit: Option<&fastgate_exec::isolation::Unit>) -> bool {
    cfg!(not(target_os = "linux"))
        || unit
            .and_then(|unit| unit.target(FIRST_STEP_SLICE))
            .is_some()
}

/// Why a step did not run or did not end: the run stopped first.
const STOPPED: &str = "the run stopped before the step ended";

/// The slices of steps are numbered from here, after any target's.
const FIRST_STEP_SLICE: usize = 1000;

/// The steps that ran so far.
#[derive(Default)]
pub(super) struct Done {
    pub reports: Vec<StepReport>,
    handoff: Handoff,
}

mod staging;

#[derive(Default)]
enum Handoff {
    #[default]
    Pending,
    Installed,
    Local,
    Changed,
}

impl Prepared {
    pub fn serial(&self) -> bool {
        self.serial
    }
}

impl Done {
    pub(super) fn unverified(&mut self, mismatch: crate::verdict_cache::PreparationMismatch) {
        use crate::verdict_cache::PreparationMismatch;
        self.handoff = match mismatch {
            PreparationMismatch::Changed => Handoff::Changed,
            PreparationMismatch::Unproven => Handoff::Local,
        };
    }

    fn install(&mut self, req: &Request<'_>, prepared: &Prepared) -> Result<(), String> {
        match self.handoff {
            Handoff::Changed => return Err("inputs changed during shared preparation".into()),
            Handoff::Pending if !prepared.serial => {
                staging::copy(&prepared.staging, &req.scratch.staging()).map_err(|e| {
                    format!("cannot copy the prepared files into private scratch: {e}")
                })?;
                self.handoff = Handoff::Installed;
            }
            _ => {}
        }
        Ok(())
    }
}

/// A step's log. A target name holds no `.`, so no target's log or folder can take this name.
fn log_name(step: &str) -> String {
    format!("step.{step}.log")
}

/// Runs each step `run` needs that has not run yet. The name of a step that failed, now or
/// earlier, when the target cannot run.
pub(super) fn run_needed(
    req: &Request<'_>,
    run: &Run,
    done: &mut Done,
    slice: Option<&RunUnit>,
    share: &dyn crate::machine::Share,
) -> Option<(String, Option<String>)> {
    for name in &run.needs {
        if let Some(prepared) = req.prepared
            && !matches!(done.handoff, Handoff::Local)
        {
            if prepared.passed.contains(name) {
                if let Err(why) = done.install(req, prepared) {
                    return Some((name.clone(), Some(why)));
                }
                continue;
            }
            return prepared
                .failed
                .clone()
                .or_else(|| Some((name.clone(), Some("missing preparation evidence".into()))));
        }
        if let Some(prev) = done.reports.iter().find(|s| &s.name == name) {
            if !prev.passed {
                return Some((name.clone(), prev.why.clone()));
            }
            continue;
        }
        let local = Preparation {
            root: req.root,
            config: req.config,
            languages: req.languages,
            dir: req.dir,
            staging: req.staging(),
            filter: req.filter,
            stop: &never,
        };
        if !run_one(&local, name, done, slice, share) {
            let why = done.reports.last().and_then(|report| report.why.clone());
            return Some((name.clone(), why));
        }
    }
    verify_needed(req, run).map(|(name, why)| (name, Some(why)))
}

fn run_one(
    req: &Preparation<'_>,
    name: &str,
    done: &mut Done,
    slice: Option<&RunUnit>,
    share: &dyn crate::machine::Share,
) -> bool {
    let index = FIRST_STEP_SLICE + done.reports.len();
    let report = one(req, name, slice.and_then(|s| s.target(index)), share);
    let passed = report.passed;
    done.reports.push(report);
    passed
}

/// Check the prepared paths again before a consumer uses them.
fn verify_needed(req: &Request<'_>, run: &Run) -> Option<(String, String)> {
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
    req: &Preparation<'_>,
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
    };
    let Some(step) = req.config.steps.get(name) else {
        return failed(log, format!("the config has no step `{name}`"));
    };
    if let Err(d) = req.config.verify_step_paths(req.root, step) {
        return failed(log, d.to_string());
    }
    let mut env = super::environment::run(req.root, &req.staging, &step.env, share);
    if req.config.strict_env {
        let (config, languages) = (req.config, req.languages);
        match super::environment::strict(config, languages, req.root, &step.env, env) {
            Ok(strict) => env = strict,
            Err(d) => return failed(log, d.cause.clone()),
        }
    }
    if !crate::process::metered_tmpdir() {
        env.insert("TMPDIR".into(), req.staging.to_string_lossy().into_owned());
    }
    let launcher = match Launcher::new(req.root, &step.wrap, &env, req.dir, &log_name, slice, share)
    {
        Ok(launcher) => launcher,
        Err(d) => return failed(log, d.cause.clone()),
    };
    let redactor = super::run_redactor(req.config, req.filter);
    let isolated = req.config.strict_env;
    let launcher = super::environment::equipped(
        launcher,
        (req.config, req.languages),
        share,
        redactor,
        &step.env,
        isolated,
    );
    let ended = launcher.run_until(&step.argv, Some(step.timeout), req.stop);
    let finished = launcher.finish();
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
    let why = why_failed(passed, ended.as_ref().err().map(|d| &**d), &evidence.faults)
        .map(|why| launcher.redact(&why))
        .or_else(|| (!passed && (req.stop)()).then(|| STOPPED.to_owned()));
    StepReport {
        name: name.to_owned(),
        passed,
        wall,
        log,
        why,
    }
}

/// Why a step did not pass, which each target it blocks carries: the error that stopped it, then
/// every fault met on the way, such as a process killed for memory, which a step that a signal
/// ended shows only as a fault. A step that only exited nonzero has none, and its log says why.
fn why_failed(passed: bool, stopped: Option<&Diagnostic>, faults: &[Diagnostic]) -> Option<String> {
    let causes: Vec<&str> = stopped
        .into_iter()
        .chain(faults.iter().filter(|d| d.severity == Severity::Error))
        .map(|d| d.cause.as_str())
        .collect();
    (!passed && !causes.is_empty()).then(|| causes.join("; "))
}

/// The evidence of a step that ran: its one whole case.
fn whole(id: &str, ended: &Ended) -> Evidence {
    let selection = Listing::Cases(vec![CaseId(id.to_owned())]);
    Evidence::new(id, selection, Some(whole_end(id, ended)))
}

/// The result of a target whose step failed.
pub(super) fn blocked(
    req: &Request<'_>,
    name: &str,
    step: &str,
    why: Option<&str>,
) -> TargetReport {
    let dir = if req.prepared.is_some() {
        req.invocation_folder
    } else {
        req.dir
    };
    let log = dir.path().join(log_name(step));
    let told = why.map_or_else(|| format!("see {}", log.display()), str::to_owned);
    let d = Diagnostic::error(
        &code::STEP_FAILED,
        format!("target `{name}` did not run: step `{step}` failed; {told}"),
    );
    faulted(name, log, d)
}

#[cfg(test)]
mod tests {
    use super::why_failed;
    use fastgate_diag::{Diagnostic, codes::run as code};

    /// A step a signal ended has no error of its own, so a fault such as a memory kill is the only
    /// reason the targets it blocks can carry.
    #[test]
    fn a_failed_step_keeps_its_faults_as_its_reason() {
        let killed = Diagnostic::error(
            &code::INTERRUPTED,
            "a process in w0.scope or its slice was killed for memory",
        );
        let why = why_failed(false, None, std::slice::from_ref(&killed));
        assert_eq!(why.as_deref(), Some(killed.cause.as_str()));
        let stopped = Diagnostic::error(&code::INTERRUPTED, "the step ran past its time limit");
        let why = why_failed(false, Some(&stopped), &[killed]).expect("a reason");
        assert!(
            why.starts_with("the step ran past") && why.contains("killed for memory"),
            "{why}"
        );
        assert_eq!(why_failed(false, None, &[]), None, "its log says why");
        assert_eq!(why_failed(true, None, &[]), None);
    }
}
