//! One target verdict over the current tracked file inventory and its independent launches.

mod launch;

use super::{Move, Phase, Request, Stopped, TargetCompletion, TargetReport, faulted, target};
use crate::CaseId;
use crate::case::{CaseResult, Reported};
use crate::command::per_file::{Completed, Plan};
use crate::contract::{Grain, Listing, Report, RunEnd};
use crate::driver::{self, Event};
use crate::judge::{evidence::Evidence, mask};
use crate::machine::LoadWatch;
use crate::process::busy;
use crate::verdict::{self, CaseStatus, TargetStatus, Verdict};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::capabilities::PeakKind;
use fastgate_exec::process::Retire;
use fastgate_exec::process::writes::Usage;
use fastgate_workspace::config::PerFile;
use launch::Group;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) fn execute(
    req: &Request<'_>,
    target: &target::In<'_>,
    settings: &PerFile,
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> target::Leaf {
    let log_name = format!("{}.log", target.name);
    let log = target.dir.path().join(&log_name);
    let run = verified_plan(req, target)
        .and_then(|plan| Group::new(req, target, settings, &log_name).map(|group| (plan, group)));
    let (plan, group) = match run {
        Ok(run) => run,
        Err(fault) => return target::Leaf::blocked(faulted(target.name, log, *fault)),
    };
    let started = Instant::now();
    progress(target::in_part(
        Event::Start {
            target: target.name,
            part: None,
        },
        target.part,
    ));
    let selection = selection(target, plan);
    watch.begin_window();
    #[cfg(target_os = "linux")]
    let read = || busy::reading(group.slice.as_ref());
    #[cfg(not(target_os = "linux"))]
    let read = || busy::Reading::Unknown;
    let (mut batch, measured) = busy::watched(&read, || group.collect(&selection, &log, progress));
    #[cfg(target_os = "linux")]
    let peak = group
        .slice
        .as_ref()
        .and_then(crate::process::scope::Slice::peak_bytes);
    #[cfg(not(target_os = "linux"))]
    let peak = batch.peak;
    if matches!(&selection, Listing::Cases(files) if !files.is_empty())
        && let Err(why) = plan.recheck(req.root, settings)
    {
        batch.faults.push(Diagnostic::error(&code::NOT_RUN, why));
    }
    let mut verdict = batch.verdict(target, selection, watch);
    stop(req, target, &mut verdict, &batch, phase);
    let outcome = match verdict.status {
        _ if verdict.filter_missed => target::Outcome::Filtered,
        TargetStatus::Passed => target::Outcome::Passed,
        TargetStatus::Failed => target::Outcome::Failed(super::StopReason::CaseFailure),
        _ => target::Outcome::Failed(super::StopReason::CouldNotRun),
    };
    let samples = Samples {
        peak,
        busy: measured,
        wall: started.elapsed(),
    };
    let report = report(req, target, verdict, batch, samples, log);
    target::Leaf { report, outcome }
}

fn verified_plan<'a>(
    req: &'a Request<'_>,
    target: &target::In<'_>,
) -> fastgate_diag::Result<&'a Plan> {
    let invalid = |why| Diagnostic::error(&code::CANNOT_START, why);
    let plan = req
        .file_cases
        .and_then(|targets| targets.get(target.name))
        .ok_or_else(|| invalid("the per-file target has no verified file inventory"))?;
    plan.verify().map_err(invalid)?;
    Ok(plan)
}

fn selection(target: &target::In<'_>, plan: &Plan) -> Listing {
    let files: Vec<_> = plan.files.iter().cloned().map(CaseId).collect();
    match target.filter {
        Some(filter) => match driver::narrow(target.name, &files, filter, Grain::File) {
            Ok(files) => Listing::Cases(files),
            Err(why) => Listing::Missed(*why),
        },
        None => Listing::Cases(files),
    }
}

#[derive(Default)]
struct Batch {
    rows: Vec<CaseResult>,
    faults: Vec<Diagnostic>,
    #[cfg(not(target_os = "linux"))]
    peak: Option<u64>,
    writes: Option<Result<Usage, &'static str>>,
    first_failure: Option<CaseId>,
    deferred: Vec<CaseId>,
}

impl Batch {
    fn case(&mut self, result: Completed) {
        #[cfg(not(target_os = "linux"))]
        {
            self.peak = self.peak.max(result.peak);
        }
        self.rows.extend(result.row);
        self.faults.extend(result.faults);
        self.writes = Some(match self.writes.take() {
            None => result.writes,
            Some(prior) => prior.and_then(|prior| {
                prior
                    .combine(result.writes?)
                    .ok_or("file write counters differ")
            }),
        });
    }

    fn retire(&mut self) {
        let (retired, why) = crate::process::finish_case_group();
        if retired != Retire::Clean || why.is_some() {
            self.writes = Some(Err("the file group did not retire cleanly"));
        }
        if let Some(why) = why {
            self.faults.push(Diagnostic::error(&code::INTERRUPTED, why));
        }
        if let Some(fault) = target::retire_fault("the file group", retired) {
            self.faults.push(fault);
        }
    }

    fn fence(&mut self, req: &Request<'_>, file: &CaseId) {
        if self.first_failure.is_some() {
            return;
        }
        self.first_failure = Some(file.clone());
        if let Some(close) = req.close_on_failure
            && let Err(why) = close()
        {
            self.faults.push(*why);
        }
    }

    fn reconcile(&self, mut selection: Listing) -> Listing {
        if let Listing::Cases(files) = &mut selection {
            let omitted: BTreeSet<_> = self
                .deferred
                .iter()
                .chain(
                    self.rows
                        .iter()
                        .filter(|row| row.reported == Reported::Skipped)
                        .map(|row| &row.id),
                )
                .collect();
            files.retain(|id| !omitted.contains(id));
        }
        selection
    }

    fn verdict(
        &mut self,
        target: &target::In<'_>,
        selection: Listing,
        watch: &LoadWatch,
    ) -> Verdict {
        let selection = self.reconcile(selection);
        let failed = self
            .rows
            .iter()
            .any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
        let end = RunEnd {
            exit: Some(i32::from(failed)),
            killed: false,
            report: Report::Read(std::mem::take(&mut self.rows)),
            crashed: false,
            no_cases: false,
        };
        let mut evidence = Evidence::new(target.name, selection, Some(end));
        evidence.faults = std::mem::take(&mut self.faults);
        evidence.budget = target.run.budget;
        evidence.pressure = super::pressure(watch, |why| Diagnostic::error(&code::NOT_RUN, why));
        verdict::decide(&evidence)
    }
}

fn stop(
    req: &Request<'_>,
    target: &target::In<'_>,
    verdict: &mut Verdict,
    batch: &Batch,
    phase: &mut Phase,
) {
    let first_case = batch.first_failure.as_ref().or_else(|| {
        verdict
            .cases
            .iter()
            .find(|case| case.status == CaseStatus::Failed)
            .map(|case| &case.result.id)
    });
    let Some(first_case) = first_case.filter(|_| req.fail_fast) else {
        return;
    };
    if batch.first_failure.is_none()
        && let Some(close) = req.close_on_failure
        && let Err(why) = close()
    {
        verdict.status = TargetStatus::NotRun;
        verdict.diagnostics.push(*why);
    }
    let redactor = super::run_redactor(req.config, req.filter);
    let show = |id: &CaseId| CaseId(redactor.apply(&id.0));
    let not_run: Vec<_> = verdict
        .cases
        .iter()
        .filter(|case| case.status == CaseStatus::NotRun)
        .map(|case| &case.result.id)
        .chain(&batch.deferred)
        .map(show)
        .collect();
    let target_completion = if not_run.is_empty() {
        TargetCompletion::Complete
    } else {
        TargetCompletion::Stopped
    };
    phase.advance(Move::Investigate(Stopped {
        target: target.name.to_owned(),
        target_completion,
        first_case: Some(show(first_case)),
        neighbourhood: Vec::new(),
        not_run: Some(not_run),
        untouched_targets: Vec::new(),
        untouched_parts: Vec::new(),
    }));
}

struct Samples {
    peak: Option<u64>,
    busy: Option<busy::Busy>,
    wall: Duration,
}

fn report(
    req: &Request<'_>,
    target: &target::In<'_>,
    verdict: Verdict,
    batch: Batch,
    samples: Samples,
    log: PathBuf,
) -> TargetReport {
    let key = |raw: &str| match target.part {
        Some(_) => (req.case_key)(&super::parts::case_name(target.name, raw)),
        None => (req.case_key)(raw),
    };
    let redactor = super::run_redactor(req.config, req.filter);
    let verdict = mask::shown(verdict, &|text| redactor.apply(text), &key);
    TargetReport {
        reused: None,
        name: target.name.to_owned(),
        status: verdict.status,
        cases: verdict.cases,
        skipped: verdict.skipped,
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
        tool: None,
        filterable: true,
        wall: samples.wall,
        peak_bytes: samples.peak,
        peak_scope: if samples.peak.is_some() {
            PeakKind::ChargedPages.scope()
        } else {
            "none"
        },
        build_placement: crate::placement::Placement::Disk("no managed build directory".into()),
        memory_note: None,
        writes: batch.writes.unwrap_or(Err("no file started")),
        busy: samples.busy,
        log,
        parts: Vec::new(),
    }
}
