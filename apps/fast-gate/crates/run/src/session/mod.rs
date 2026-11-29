//! One run of several targets: the share of the machine taken before any prepare and held until
//! every process tree retired, the steps run once each before the targets that need them, then
//! each target in turn at the run's full width.
//!
//! With the guard on, the whole run lives in one slice with swap off, stopped on every return path
//! and on a signal. With it off, fast-gate reaps and kills its children's trees through `/proc`. A
//! fault in one target or step is that target's result: the targets that finished keep theirs.

mod steps;
mod target;

use crate::case::CaseId;
use crate::contract::Filter;
use crate::driver::Event;
use crate::guard::{self, Guard};
use crate::machine::{LoadWatch, Machine, Need, Seen, Share};
use crate::process::{owned, scope, tree};
use crate::verdict::{Judged, TargetStatus};
use fast_gate_config::Config;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    pub filter: Option<&'a Filter>,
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
    /// The runner can run one chosen case, so a failure's rerun names it; else a rerun runs the
    /// whole target.
    pub filterable: bool,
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
    /// The filter as given, such as `--filter lease`, when the run kept only some cases.
    pub filter: Option<String>,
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
    let mut diagnostics: Vec<Diagnostic> = no_queue(share.as_ref()).into_iter().collect();
    let slice = guarded(req, &mut diagnostics)?;
    let watch = LoadWatch::start();
    let mut done = steps::Done::default();
    let mut targets = each_target(
        req,
        share.width(),
        slice.as_ref(),
        &watch,
        &mut done,
        progress,
    );
    owned::hold_if_stopping();
    if req.filter.is_some() {
        spare_filter_misses(&mut targets);
    }
    let seen = watch.stop();
    // The slice stops, and the share is let go, only after every tree has retired.
    drop(slice);
    let (queue, width) = (share.queue().to_owned(), share.width());
    drop(share);
    Ok(Report {
        targets,
        filter: req.filter.map(|f| kept_filter(req, f)),
        steps: done.reports,
        width,
        queue,
        seen,
        diagnostics,
    })
}

/// The run's filter as the record keeps it, masked with every secret any target or step of the run
/// is given, because the record outlives the run and the filter's text is the user's own.
fn kept_filter(req: &Request<'_>, f: &Filter) -> String {
    let vars = req
        .config
        .runs
        .values()
        .flat_map(|r| &r.env)
        .chain(req.config.steps.values().flat_map(|s| &s.env))
        .map(|(k, v)| (k.as_str(), v.as_str()));
    crate::process::redact::Redactor::from_process_and(vars).apply(&format!(
        "{} {}",
        f.flag(),
        f.text()
    ))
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

/// The run's slice with swap off, or with the guard off none, after making fast-gate the reaper of
/// its children's trees. Either way the run's processes are recorded for a signal to stop.
fn guarded(
    req: &Request<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> fast_gate_diag::Result<Option<OwnedSlice>> {
    owned::install().map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
    match req.guard {
        Guard::Required => {
            let slice =
                scope::RunSlice::start(req.run_id).map_err(|why| guard::unavailable(&why))?;
            owned::own(Some(&slice));
            Ok(Some(OwnedSlice(slice)))
        }
        Guard::Off => {
            let verified = guard::verify_no_swap()?;
            tree::become_subreaper().map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
            owned::own(None);
            diagnostics.push(guard::off_warning(&verified));
            Ok(None)
        }
    }
}

/// The run's slice, stopped when the run ends on any path.
pub(crate) struct OwnedSlice(scope::RunSlice);

impl std::ops::Deref for OwnedSlice {
    type Target = scope::RunSlice;
    fn deref(&self) -> &scope::RunSlice {
        &self.0
    }
}

impl Drop for OwnedSlice {
    fn drop(&mut self) {
        self.0.stop();
        owned::release();
    }
}

/// Runs each target in order, each after the steps it needs. A fault in one target is that
/// target's report, so every other target still runs.
fn each_target(
    req: &Request<'_>,
    width: u32,
    slice: Option<&OwnedSlice>,
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
) -> Vec<TargetReport> {
    let mut targets = Vec::new();
    for (index, name) in req.targets.iter().enumerate() {
        let Some(run) = req.config.runs.get(name) else {
            targets.push(target::unknown(req, name));
            continue;
        };
        let t = target::In {
            name,
            run,
            index,
            width,
            slice,
        };
        targets.push(match steps::run_needed(req, run, done, slice) {
            Some(step) => steps::blocked(req, name, &step),
            None => target::run(req, &t, watch, progress),
        });
    }
    targets
}

/// With a filter over several targets, the case may live in only some of them: a target the
/// filter misses, with no other fault, then has no tests, with a warning, and the miss is an error
/// only when the filter matched no case in any target.
fn spare_filter_misses(targets: &mut [TargetReport]) {
    // Only a target whose one fault is the miss: a runner fault beside it must stand.
    let missed = |t: &TargetReport| {
        let errors: Vec<_> = t
            .diagnostics
            .iter()
            .filter(|d| d.severity == fast_gate_diag::Severity::Error)
            .collect();
        !errors.is_empty()
            && errors
                .iter()
                .all(|d| d.code.id == code::FILTER_MATCHES_NOTHING.id)
    };
    if targets.iter().all(missed) {
        return;
    }
    for t in targets.iter_mut().filter(|t| missed(t)) {
        t.status = TargetStatus::NoTests;
        for d in &mut t.diagnostics {
            if d.code.id == code::FILTER_MATCHES_NOTHING.id {
                d.severity = fast_gate_diag::Severity::Warning;
            }
        }
    }
}

/// The diagnostic of a target whose fault stopped it, with no cases.
fn faulted(name: &str, log: PathBuf, d: Diagnostic) -> TargetReport {
    TargetReport {
        name: name.to_owned(),
        status: match d.code.exit {
            fast_gate_diag::ExitClass::Failed => TargetStatus::Failed,
            _ => TargetStatus::NotRun,
        },
        cases: Vec::new(),
        skipped: 0,
        diagnostics: vec![d],
        tool: None,
        filterable: false,
        wall: Duration::ZERO,
        peak_bytes: None,
        peak_scope: "none",
        log,
    }
}

#[cfg(test)]
mod spare_tests {
    use super::*;

    #[test]
    fn a_miss_beside_a_runner_fault_is_never_excused_by_another_targets_match() {
        let miss = || Diagnostic::error(&code::FILTER_MATCHES_NOTHING, "missed");
        let mut killed = faulted("k", PathBuf::from("k.log"), miss());
        killed
            .diagnostics
            .push(Diagnostic::error(&code::INTERRUPTED, "killed"));
        let plain = faulted("m", PathBuf::from("m.log"), miss());
        let mut peer = faulted("p", PathBuf::from("p.log"), miss());
        peer.diagnostics.clear();
        peer.status = TargetStatus::Passed;
        let mut targets = vec![killed, plain, peer];
        spare_filter_misses(&mut targets);
        assert_eq!(targets[0].status, TargetStatus::NotRun, "the kill stands");
        assert_eq!(
            targets[1].status,
            TargetStatus::NoTests,
            "a plain miss is spared"
        );
    }
}
