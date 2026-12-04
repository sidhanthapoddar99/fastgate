//! Bound the optional recorded launch separately from the native verdict.

use super::super::capacity::Plan;
use super::super::{BUILD_FAILED, NextestRunner, Pass, Schedule};
use super::{Attempt, Completed, build, failed, profile, tool, wire};
use crate::CaseId;
use crate::contract::{
    CaseSubset, Executed, Filter, Listing, ResultSink, RunCtx, RunEnd, RustCaseMode,
};
use crate::folder::{Folder, Producer, RustProducerLease};
use crate::process::Retire;
use crate::session::Phase;
use fastgate_diag::Result;
use fastgate_process::deadline::MonotonicDeadline;
use std::time::{Duration, Instant};

pub(super) fn supervised(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    exe: String,
    capacity: Option<Plan>,
) -> Result<Attempt> {
    let ctx = pass.ctx;
    let mode = ctx.launcher.rust_case_mode();
    let enabled = filter.is_none()
        && !matches!(runner.schedule, Schedule::Around(_))
        && ctx.launcher.records_rust_cases();
    let disk = (enabled && mode == RustCaseMode::TracedProducer)
        .then(|| producer_disk(ctx))
        .flatten();
    if enabled
        && (disk.is_some() || mode == RustCaseMode::RetiredExecutables)
        && let Some(result) = launch_attempt(
            runner,
            pass,
            filter,
            phase,
            sink,
            Launch {
                exe: &exe,
                capacity: capacity.clone(),
                disk,
                mode: Some(mode),
            },
        )?
    {
        return Ok(result);
    }
    launch_attempt(
        runner,
        pass,
        filter,
        phase,
        sink,
        Launch {
            exe: &exe,
            capacity,
            disk: None,
            mode: None,
        },
    )?
    .ok_or_else(|| {
        failed(
            ctx,
            "an ordinary native launch returned a recorder-only receipt",
        )
    })
}

struct Launch<'a> {
    exe: &'a str,
    capacity: Option<Plan>,
    disk: Option<RustProducerLease>,
    mode: Option<RustCaseMode>,
}

fn launch_attempt(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    launch: Launch<'_>,
) -> Result<Option<Attempt>> {
    let ctx = pass.ctx;
    let mut producer = Producer::create(ctx.scratch, ctx.launcher)?;
    let Launch {
        exe,
        capacity,
        disk,
        mode,
    } = launch;
    let (deadline, recording) = launch_limits(ctx, mode, disk.as_ref())?;
    let record_cases = mode.is_some();
    stage(
        runner,
        pass,
        filter,
        &producer.folder,
        deadline,
        capacity,
        recording,
    )?;
    let path = producer
        .folder
        .path()
        .to_str()
        .ok_or_else(|| failed(ctx, "the native runner input path is not UTF-8"))?;
    let mut argv = Vec::new();
    use fastgate_process::process::scope;
    if record_cases
        && let Ok(fences) = std::env::var(scope::CTL_FENCE_COPIES_ENV)
        && !fences.is_empty()
    {
        argv.extend(scope::scheduler_prefix(fences));
    }
    argv.extend([exe.into(), wire::COMMAND.into(), path.into()]);
    let reply = observe(
        ctx,
        &producer.folder,
        &argv,
        deadline,
        sink,
        mode,
        disk.as_ref(),
    )?;
    if record_cases
        && let Ok(Some(peak)) = wire::read_optional(&producer.folder, wire::RECORDER_PEAK)
    {
        ctx.launcher.remember_recorder_peak(peak);
    }
    let result = match reply {
        wire::Reply::RecordingUnavailable { reason } if record_cases => {
            ctx.launcher.note(&format!(
                "Rust producer evidence unavailable: {}",
                ctx.launcher.redact(&reason)
            ));
            return Ok(None);
        }
        wire::Reply::RecordingUnavailable { .. } => {
            return Err(failed(
                ctx,
                "an ordinary native launch returned a recorder-only receipt",
            ));
        }
        wire::Reply::Unavailable { reason } => Ok(Attempt::Unavailable(reason)),
        wire::Reply::Unbuilt { reason } => Ok(Attempt::Executed(Box::new(Executed {
            inventory: Listing::Unbuilt(*super::super::fault::failed(
                ctx,
                &reason,
                Some(BUILD_FAILED),
            )),
            tool: tool(),
            end: Some(RunEnd {
                exit: Some(BUILD_FAILED),
                killed: false,
                report: crate::contract::Report::Missing,
                crashed: false,
                no_cases: false,
            }),
            faults: Vec::new(),
            warnings: Vec::new(),
            prior_attempts: Vec::new(),
            rust_cases: None,
        }))),
        wire::Reply::Incomplete { reason } => Err(failed(ctx, reason)),
        wire::Reply::Completed {
            exit,
            selected,
            subset_applied,
            first_failure,
            warning,
            case_evidence,
        } => {
            if let Some(applied) = subset_applied {
                if filter.is_some()
                    || !record_cases
                    || !ctx.subset.is_some_and(|plan| plan.permits(&applied))
                    || !matches_native_report(&applied, &selected)
                {
                    return Err(failed(
                        ctx,
                        "the scheduler applied a different case selection",
                    ));
                }
                sink.applied_subset(&applied);
            }
            if ctx.launcher.captures_artifacts()
                && let Ok(stamps) = wire::read(&producer.folder, wire::EXECUTABLES)
            {
                ctx.launcher.keep_executables(stamps);
            }
            let result = Completed {
                exit,
                selected,
                first_failure,
                warning,
                case_evidence,
                record_cases,
            };
            let mut executed = result.finish(runner, pass, filter, phase, &producer.folder);
            if let Some(lease) = disk
                && let Some(evidence) = &mut executed.rust_cases
            {
                evidence.producer_directory = Some(lease.token().clone());
                sink.rust_producer(lease);
                if ctx.launcher.retains_rust_case_proof() {
                    producer.defer_cleanup();
                }
            }
            Ok(Attempt::Executed(Box::new(executed)))
        }
    }?;
    Ok(Some(result))
}

fn matches_native_report(applied: &CaseSubset, selected: &[CaseId]) -> bool {
    let mut selected: Vec<_> = selected.iter().collect();
    selected.sort_unstable();
    applied
        .run()
        .iter()
        .filter(|id| !super::super::is_doc(id))
        .eq(selected)
}

fn launch_limits(
    ctx: &RunCtx<'_>,
    mode: Option<RustCaseMode>,
    disk: Option<&RustProducerLease>,
) -> Result<(Instant, Option<wire::RecordCases>)> {
    let clock_fault = || failed(ctx, "the target deadline overflowed");
    let now = Instant::now();
    let Some(mode) = mode else {
        return Ok((
            now.checked_add(ctx.run.timeout).ok_or_else(clock_fault)?,
            None,
        ));
    };
    let recorder = match mode {
        RustCaseMode::TracedProducer => (ctx.run.timeout / 2).min(Duration::from_secs(300)),
        RustCaseMode::RetiredExecutables => (ctx.run.timeout / 10).min(Duration::from_secs(10)),
    };
    let until = now.checked_add(recorder).ok_or_else(clock_fault)?;
    let deadline = until
        .checked_add(ctx.run.timeout)
        .and_then(|limit| limit.checked_add(fastgate_process::process::capture::GRACE))
        .ok_or_else(clock_fault)?;
    let recording = wire::RecordCases {
        root: ctx.root.to_owned(),
        mode,
        directory: disk.map(|lease| lease.token().clone()),
        deadline: MonotonicDeadline::from_instant(until).ok_or_else(clock_fault)?,
        verdict_timeout: ctx.run.timeout,
        memory_cap: ctx.launcher.recorder_memory_cap(),
    };
    Ok((deadline, Some(recording)))
}

fn producer_disk(ctx: &RunCtx<'_>) -> Option<RustProducerLease> {
    match RustProducerLease::claim(ctx.root, ctx.target) {
        Ok(lease) => Some(lease),
        Err(why) => {
            ctx.launcher.note(&format!(
                "Rust producer evidence unavailable: {}",
                ctx.launcher.redact(&why.to_string())
            ));
            None
        }
    }
}

fn stage(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    folder: &Folder,
    deadline: Instant,
    capacity: Option<Plan>,
    recording: Option<wire::RecordCases>,
) -> Result<()> {
    let ctx = pass.ctx;
    let mut width = crate::test_width(runner.settings.threads, ctx.width);
    if let Some(plan) = &capacity {
        let (_, maximum) = plan.limits(width).map_err(|why| failed(ctx, why))?;
        width = maximum;
    }
    let request = wire::Request {
        cargo: build::Cargo::new(ctx, runner.settings),
        artifact_root: ctx
            .launcher
            .captures_artifacts()
            .then(|| ctx.root.to_owned()),
        deadline: MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| failed(ctx, "the native runner deadline could not be shared"))?,
        case_cap: ctx.case_cap().unwrap_or(ctx.run.timeout),
        width: width as usize,
        capacity,
        subset: recording
            .as_ref()
            .and_then(|recording| ctx.subset.filter(|subset| subset.mode() == recording.mode))
            .cloned(),
        case_recording: recording,
        config_filter: runner.settings.filter.clone(),
        filter: filter.cloned(),
        run_ignored: runner.settings.run_ignored,
        fail_fast: matches!(runner.schedule, Schedule::FailFast),
        around: match runner.schedule {
            Schedule::Around(ids) => Some(ids.to_vec()),
            _ => None,
        },
    };
    if !ctx.case_order.is_empty()
        && let Err(why) = wire::write(folder, wire::ORDER, ctx.case_order)
    {
        ctx.launcher.note(&format!(
            "could not stage case history: {}",
            ctx.launcher.redact(&why)
        ));
    }
    profile::write(pass, folder)
        .and_then(|()| wire::write(folder, wire::REQUEST, &request))
        .map_err(|why| failed(ctx, why))
}

fn observe(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    argv: &[String],
    deadline: Instant,
    sink: &mut dyn ResultSink,
    mode: Option<RustCaseMode>,
    disk: Option<&RustProducerLease>,
) -> Result<wire::Reply> {
    let mut saw_case = false;
    let mut invalid = false;
    let ended = ctx.launcher.run_delegated(
        argv,
        &crate::rust_runner_env(),
        remaining(ctx, deadline)?,
        mode.is_some(),
        &mut |line| {
            let Some(text) = line.strip_prefix(wire::CASE_LINE) else {
                return true;
            };
            saw_case = true;
            match serde_json::from_str::<wire::Event>(text) {
                Ok(event) => {
                    let case = event.case();
                    if let Some(message) = &case.message {
                        ctx.launcher.note(&format!("{}: {message}", case.id));
                    }
                    sink.case(case);
                }
                Err(_) => invalid = true,
            }
            false
        },
    );
    let retirement = ctx.launcher.freeze().inspect_err(|_| {
        // The owner can no longer prove that no process has a live Cargo path here.
        if let Some(disk) = disk {
            disk.handoff();
        }
    })?;
    let ended = ended?;
    if retirement != Retire::Clean || ended.killed || invalid {
        return Err(failed(
            ctx,
            "the native scheduler did not return complete evidence",
        ));
    }
    let reply: wire::Reply = wire::read(folder, wire::REPLY).map_err(|why| failed(ctx, why))?;
    if ended.exit != Some(reply.exit())
        || (saw_case
            && matches!(
                reply,
                wire::Reply::RecordingUnavailable { .. }
                    | wire::Reply::Unavailable { .. }
                    | wire::Reply::Unbuilt { .. }
            ))
    {
        return Err(failed(
            ctx,
            "the native scheduler's receipt disagrees with its exit or case events",
        ));
    }
    Ok(reply)
}

fn remaining(ctx: &RunCtx<'_>, deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| {
            failed(
                ctx,
                "the target reached its deadline before the next producer",
            )
        })
}
