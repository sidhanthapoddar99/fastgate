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
use crate::skips::SkipList;
use crate::verdict::{self, CaseStatus, TargetStatus, Verdict};
use fastgate_diag::room::Room;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::writes::Usage;
use fastgate_exec::process::{Retire, left::Left};
use fastgate_workspace::config::PerFile;
use launch::Group;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) fn execute(
    req: &Request<'_>,
    target: &target::In<'_>,
    settings: &PerFile,
    (env, cases): (
        std::collections::BTreeMap<String, String>,
        Option<&super::resources::Cases<'_>>,
    ),
    watch: &LoadWatch,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> target::Leaf {
    let log_name = format!("{}.log", target.name);
    let log = target.dir.path().join(&log_name);
    let run = verified_plan(req, target).and_then(|plan| {
        Group::new(req, target, settings, env, &log_name, cases).map(|group| (plan, group))
    });
    let (plan, group) = match run {
        Ok(run) => run,
        Err(fault) => return target::Leaf::blocked(faulted(target.name, log, *fault)),
    };
    let started = Instant::now();
    let waits = target::WaitsFrom::start(target.run);
    progress(target::in_part(
        Event::Start {
            target: target.name,
            part: None,
        },
        target.part,
    ));
    let left_out = crate::skips::left_out(target.run, target.filter);
    let (selection, skipped) = leave_out(selection(target, plan), &left_out);
    let (list, _) = SkipList::read(target.run, &left_out, &skipped);
    watch.begin_window();
    let reading = group.reader();
    let read = || busy::Sample::from(reading());
    let memory = group.memory_reader();
    let redactor = &req.redactor;
    let show = |text: &str| redactor.apply(text);
    let files = group.looks(&show);
    let look = |at| files.look(at);
    let (mut batch, used) = busy::watched(&read, &memory, &look, || {
        let _run = fastgate_base::trace::target_span("command_run", target.name);
        group.collect(&selection, &log, progress)
    });
    // A file that was stopped has a result that says so.
    let _ = files.end(|_| true);
    let peak = group.peak(batch.peak);
    if matches!(&selection, Listing::Cases(files) if !files.is_empty())
        && let Err(why) = plan.recheck(req.root, settings)
    {
        batch.faults.push(Diagnostic::error(&code::NOT_RUN, why));
    }
    batch.rows.extend(skipped);
    let mut verdict = batch.verdict(target, selection, watch);
    if target.filter.is_none() {
        verdict.diagnostics.extend(list.warnings(target.name));
    }
    stop(req, target, &mut verdict, &batch, phase);
    let outcome = match verdict.status {
        _ if verdict.filter_missed => target::Outcome::Filtered,
        TargetStatus::Passed => target::Outcome::Passed,
        TargetStatus::Failed => target::Outcome::Failed(super::StopReason::CaseFailure),
        _ => target::Outcome::Failed(super::StopReason::CouldNotRun),
    };
    let samples = Samples {
        peak,
        used,
        wall: started.elapsed(),
        waits: waits.so_far(),
        left: batch.left.take(),
        tests: group.times().shown(&show),
    };
    let retired = !batch.unretired;
    let report = report(req, target, (verdict, list), batch, samples, log);
    target::Leaf {
        report,
        outcome,
        retired,
    }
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

/// `selection` without the files `left_out`, and a row for each of those it held.
fn leave_out(selection: Listing, left_out: &[CaseId]) -> (Listing, Vec<CaseResult>) {
    let Listing::Cases(files) = selection else {
        return (selection, Vec::new());
    };
    let (out, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|id| left_out.contains(id));
    let row = |id| CaseResult::new(id, Reported::Skipped, None);
    (Listing::Cases(files), out.into_iter().map(row).collect())
}

#[derive(Default)]
struct Batch {
    unretired: bool,
    rows: Vec<CaseResult>,
    faults: Vec<Diagnostic>,
    peak: Option<u64>,
    writes: Option<Result<Usage, &'static str>>,
    first_failure: Option<CaseId>,
    deferred: Vec<CaseId>,
    left: Option<Left>,
    start_wait: Option<Room>,
}

impl Batch {
    fn case(&mut self, result: Completed) {
        self.unretired |= !result.retired;
        self.peak = self.peak.max(result.peak);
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
        let settled = crate::process::finish_case_group();
        self.left = settled.left;
        self.record_retirement(settled.retire, settled.faults.into_iter().next());
    }

    fn record_retirement(&mut self, retired: Retire, why: Option<String>) {
        if retired != Retire::Clean || why.is_some() {
            self.unretired |= retired == Retire::Unknown || why.is_some();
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
    let show = |id: &CaseId| CaseId(req.redactor.apply(&id.0));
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
    used: busy::Used,
    wall: Duration,
    waits: super::Waits,
    left: Option<Left>,
    tests: crate::running::TestTimes,
}

fn report(
    req: &Request<'_>,
    target: &target::In<'_>,
    (verdict, list): (Verdict, SkipList),
    batch: Batch,
    samples: Samples,
    log: PathBuf,
) -> TargetReport {
    let key = |raw: &str| match target.part {
        Some(_) => (req.case_key)(&super::parts::case_name(target.name, raw)),
        None => (req.case_key)(raw),
    };
    let show = |text: &str| req.redactor.apply(text);
    let verdict = mask::shown(verdict, &show, &key);
    TargetReport {
        left_running: target::longest_wait(samples.left, &verdict.cases),
        cases: verdict.cases,
        skipped: verdict.skipped.len(),
        skipped_cases: verdict.skipped,
        skip_list: list.map(&show),
        diagnostics: verdict.diagnostics,
        filter_missed: verdict.filter_missed,
        unmatched: verdict.unmatched,
        filterable: true,
        waits: samples.waits,
        test_times: samples.tests,
        start_wait: batch.start_wait,
        wall: samples.wall,
        peak_bytes: samples.peak,
        peak_scope: super::peak_scope(samples.peak),
        writes: batch.writes.unwrap_or(Err("no file started")),
        average: samples.used.memory,
        busy: samples.used.busy,
        // Each file is a command of its own, so no runner said anything of a tool or a build.
        ..TargetReport::unmeasured(
            target.name,
            verdict.status,
            log,
            "no managed build directory",
        )
    }
}

#[cfg(test)]
#[test]
fn a_clean_group_cannot_clear_unknown_file_retirement() {
    let mut batch = Batch::default();
    let mut file = Completed::stopped(Diagnostic::error(
        &code::INTERRUPTED,
        "file slice retirement unknown",
    ));
    file.retired = false;
    batch.case(file);
    batch.record_retirement(Retire::Clean, None);
    let _taken = std::mem::take(&mut batch.faults);
    assert!(batch.unretired);
}

#[cfg(test)]
#[test]
fn a_missing_report_is_not_an_unknown_file_retirement() {
    let mut batch = Batch::default();
    batch.case(Completed::stopped(Diagnostic::error(
        &code::NO_REPORT,
        "missing JUnit",
    )));
    batch.record_retirement(Retire::Clean, None);
    assert!(!batch.unretired);
    assert!(!batch.faults.is_empty());
}

#[cfg(test)]
#[test]
fn unknown_group_retirement_survives_clean_files() {
    let mut batch = Batch::default();
    batch.record_retirement(Retire::Unknown, None);
    assert!(batch.unretired);
}
