//! The steps a target needs, each run once per preparation attempt.
//! A step passes only when its command exits 0 inside its time limit and its whole tree ends by
//! itself, because a target that reads a step's output must not start while the step still writes.

use super::{Request, RunUnit, StepReport, TargetReport, faulted, target};
use crate::case::CaseId;
use crate::command::whole_end;
use crate::contract::Listing;
use crate::judge::driver::Event;
use crate::judge::evidence::Evidence;
use crate::process::{Ended, Launcher};
use crate::verdict::{self, TargetStatus};
use crate::verdict_cache::Mark;
use fastgate_diag::blocked::{Blocked, Failed};
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use fastgate_exec::process::owned;
use fastgate_workspace::config::{Run, RunKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The coordinator owns the staging folder until all consumers have retired.
/// Only the authenticated job plan can supply the result to a worker.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Prepared {
    staging: PathBuf,
    serial: bool,
    #[serde(default)]
    pub seal: crate::verdict_cache::preparation::Seal,
    pub passed: Vec<String>,
    pub failed: Option<(String, Option<String>)>,
}

/// Inputs used to supervise a step, for a target of this run or for every leaf that shares it.
struct Preparation<'a> {
    root: &'a Path,
    config: &'a fastgate_workspace::config::Config,
    languages: &'a crate::language::Languages<'a>,
    dir: &'a fastgate_base::fs::claimed::Claimed,
    staging: PathBuf,
    /// Whether a step checks its services afresh: some leaf that needs it may reuse no pass.
    fresh: bool,
    redactor: &'a crate::process::redact::Redactor,
}

impl Request<'_> {
    pub(super) fn staging(&self) -> PathBuf {
        self.prepared
            .filter(|p| p.serial)
            .map_or_else(|| self.scratch.staging(), |p| p.staging.clone())
    }
}

/// Runs the shared steps `names` for every leaf of the run that needs them, in `slice` or else the
/// share's unit, and leaves their files in `staging`. Stops at the first that fails; each leaf that
/// needs it reports its own blocked state.
pub(super) fn shared(
    req: &Request<'_>,
    (names, staging, fresh): (&[String], PathBuf, bool),
    (slice, share): (Option<&RunUnit>, &dyn crate::machine::Share),
    (done, progress): (&mut Done, &mut dyn FnMut(Event<'_>)),
) -> Prepared {
    let preparation = Preparation {
        root: req.root,
        config: req.config,
        languages: req.languages,
        dir: req.dir,
        staging,
        fresh,
        redactor: &req.redactor,
    };
    let mut result = Prepared {
        staging: preparation.staging.clone(),
        serial: false,
        seal: Default::default(),
        passed: Vec::new(),
        failed: None,
    };
    for name in names {
        let red = || mark_needing(req, None, name);
        if !run_one(&preparation, name, (done, progress), (slice, share), red) {
            let why = done.reports.last().and_then(|r| r.why.clone());
            result.failed = Some((name.clone(), why));
            break;
        }
        result.passed.push(name.clone());
    }
    result.serial = !staging::can_copy(&result.staging);
    result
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
    Changed(String),
}

impl Prepared {
    pub fn serial(&self) -> bool {
        self.serial
    }

    /// The folder the steps left their files in.
    pub fn staging(&self) -> &Path {
        &self.staging
    }

    /// The result of shared steps that the run stopped before they ended, with `staging` their
    /// folder and `step` the first of them, so every leaf that needs them is blocked.
    pub fn stopped(staging: PathBuf, step: &str) -> Self {
        Self {
            staging,
            serial: false,
            seal: Default::default(),
            passed: Vec::new(),
            failed: Some((step.to_owned(), Some(STOPPED.to_owned()))),
        }
    }
}

impl Done {
    pub(super) fn unverified(&mut self, why: String) {
        self.handoff = Handoff::Changed(why);
    }

    fn install(&mut self, req: &Request<'_>, prepared: &Prepared) -> Result<(), String> {
        if prepared.seal.blocked()
            && let Some(change) = &prepared.seal.change
        {
            return Err(change.message());
        }
        match self.handoff {
            Handoff::Changed(ref why) => return Err(why.clone()),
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
    mut cache: Option<&mut crate::verdict_cache::Run<'_>>,
    (done, progress): (&mut Done, &mut dyn FnMut(Event<'_>)),
    slice: Option<&RunUnit>,
    share: &dyn crate::machine::Share,
) -> Option<(String, Option<String>)> {
    let looked = cache.as_deref();
    let fresh = crate::verdict_cache::fresh_steps(req.config, req.targets, &run.needs, |name| {
        looked.is_some_and(|run| run.inspected(name))
    });
    for name in &run.needs {
        if let Some(prepared) = req.prepared {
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
            fresh,
            redactor: &req.redactor,
        };
        let mut waiting = Vec::new();
        if let Some(cache) = cache.as_deref_mut() {
            waiting = super::reuse::waiting(req, name, (share, slice), cache);
            cache.look_before_step(&waiting);
            cache.step_starts();
        }
        let red = || mark_needing(req, cache.as_deref_mut(), name);
        let passed = run_one(&local, name, (done, progress), (slice, share), red);
        if let Some(cache) = cache.as_deref_mut() {
            cache.step_ends();
        }
        if !passed {
            let why = done.reports.last().and_then(|report| report.why.clone());
            return Some((name.clone(), why));
        }
        if let Some(cache) = cache.as_deref_mut() {
            cache.commands_ended();
            cache.step_ran(name);
            cache.look_past_step(waiting);
            let behind = super::reuse::behind(req, (name, done), (share, slice), cache);
            cache.look_after_steps(behind);
        }
    }
    let (name, why) = verify_needed(req, run)?;
    mark_needing(req, cache, &name);
    Some((name, Some(why)))
}

/// Marks every target that needs the failed step `step` as red, whether this run selects it or not:
/// a step is part of what its targets rest on. A part rests on its parent's steps too.
///
/// The step may have written what they read, so one that this run looked up is marked for the files
/// it was looked up with, and any other one counts from the start of the run.
fn mark_needing(
    req: &Request<'_>,
    mut cache: Option<&mut crate::verdict_cache::Run<'_>>,
    step: &str,
) {
    if owned::stopping() {
        return;
    }
    let runs = &req.config.runs;
    let needing = runs
        .iter()
        .filter(|(_, run)| run.needs.iter().any(|need| need == step));
    let leaves = needing.flat_map(|(name, run)| match &run.kind {
        RunKind::Parts(names) => names.as_slice(),
        _ => std::slice::from_ref(name),
    });
    let leaves: BTreeSet<&str> = leaves.map(String::as_str).collect();
    let mut marked = |leaf: &str| {
        let cache = cache.as_deref_mut();
        cache.is_some_and(|cache| cache.mark_red(leaf, None))
    };
    let left: Vec<&str> = leaves.into_iter().filter(|leaf| !marked(leaf)).collect();
    if !left.is_empty() {
        (req.mark)(&left, Mark::Red { since: None });
    }
}

/// Runs the step `name` and says whether it passed. `red` ends the passes that rest on it, before
/// anyone is told that it failed.
fn run_one(
    req: &Preparation<'_>,
    name: &str,
    (done, progress): (&mut Done, &mut dyn FnMut(Event<'_>)),
    (slice, share): (Option<&RunUnit>, &dyn crate::machine::Share),
    red: impl FnOnce(),
) -> bool {
    let index = FIRST_STEP_SLICE + done.reports.len();
    progress(Event::Step(name, None));
    let report = one(req, name, slice.and_then(|s| s.target(index)), share);
    let passed = report.passed;
    if !passed {
        red();
    }
    progress(Event::Step(name, Some(passed)));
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
        started_ms: None,
        wall: Duration::ZERO,
        log,
        why: Some(why),
        unkept: None,
        start_wait: None,
    };
    let Some(step) = req.config.steps.get(name) else {
        return failed(log, format!("the config has no step `{name}`"));
    };
    if let Err(d) = req.config.verify_step_paths(req.root, step) {
        return failed(log, d.to_string());
    }
    // A step runs from the project root.
    let started = step.wrap.first().into_iter().chain(step.argv.first());
    if let Err(d) = super::environment::refuse_hidden((req.root, req.root), &step.env, started) {
        return failed(log, d.cause.clone());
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
    let id = format!("step.{name}");
    if req.fresh
        && let Err(d) = req.languages.go_flags.guard(
            super::go_flags::Command::step(req.root, step),
            &mut env,
            req.config.strict_env,
        )
    {
        return failed(log, d.cause.clone());
    }
    let launcher = Launcher::new(
        req.root,
        &step.wrap,
        &env,
        (req.dir, &log_name),
        slice,
        share,
        req.redactor,
    );
    let settings = (req.config, req.languages);
    let launcher = match launcher.and_then(|made| {
        super::environment::equipped(made, settings, share, (&step.env, step.timeout))
    }) {
        Ok(launcher) => launcher,
        Err(d) => return failed(log, d.cause.clone()),
    };
    let started_ms = Some(fastgate_base::time::now_ms());
    let ended = launcher.run(&step.argv, &[], step.timeout, &mut |_| true);
    let finished = launcher.finish();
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
    let stopped = stopped_by(&ended, step.timeout);
    let why =
        why_failed(passed, stopped.as_ref(), &evidence.faults).map(|why| launcher.redact(&why));
    StepReport {
        name: name.to_owned(),
        passed,
        started_ms,
        wall,
        log,
        why,
        unkept: None,
        start_wait: launcher.start_wait(),
    }
}

/// What stopped a step before it ended by itself: the error that ended its launch, or its time
/// limit `limit`, at which fastgate killed its tree. A step that only exited nonzero has neither.
fn stopped_by(ended: &fastgate_diag::Result<Ended>, limit: Duration) -> Option<Diagnostic> {
    match ended {
        Err(d) => Some((**d).clone()),
        Ok(ended) if ended.killed => Some(Diagnostic::error(
            &code::INTERRUPTED,
            format!(
                "the step ran past its time limit of {}s",
                limit.as_secs_f64()
            ),
        )),
        Ok(_) => None,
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
    let text = match (req.prepared, why) {
        (Some(prepared), Some(reason)) if prepared.failed.is_none() => {
            format!("target `{name}` did not run: {reason}")
        }
        _ => {
            let log = log.to_string_lossy();
            let by = Failed {
                step,
                why,
                log: Some(&log),
            };
            Blocked { target: name, by }.to_string()
        }
    };
    let d = Diagnostic::error(&code::STEP_FAILED, text);
    faulted(name, log, d)
}

/// The result of a target whose recipe failed.
pub(super) fn behind_recipe(name: &str, by: crate::recipes::Blocked) -> TargetReport {
    let log = by.log.to_string_lossy();
    let failed = Failed {
        step: &by.block,
        why: by.why.as_deref(),
        log: Some(&log),
    };
    let blocked = Blocked {
        target: name,
        by: failed,
    };
    let d = Diagnostic::error(&code::STEP_FAILED, blocked.to_string());
    faulted(name, by.log.clone(), d)
}

/// The error of the shared steps' own run when a step in `prepared` failed: the step, why, and the
/// log in `steps`. Each target the step blocks says the same, so the run that ran them never ends
/// failed without an error that says why.
pub(super) fn failure(prepared: &Prepared, steps: &[StepReport]) -> Option<Diagnostic> {
    let (step, why) = prepared.failed.as_ref()?;
    let log = &steps.iter().find(|report| &report.name == step)?.log;
    let text = Failed {
        step,
        why: why.as_deref(),
        log: Some(&log.to_string_lossy()),
    };
    Some(Diagnostic::error(&code::STEP_FAILED, text.to_string()))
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
