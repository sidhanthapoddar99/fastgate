//! Supervise the bundled scheduler and reconcile its verdict with its final receipt.

use super::super::logged::Logged;
use super::super::{BUILD_FAILED, NextestRunner, Pass, Schedule};
use super::{Attempt, Completed, build, failed, profile, tool, wire};
use crate::contract::{Executed, Filter, Listing, ResultSink, RunCtx, RunEnd};
use crate::folder::{Folder, Producer};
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
) -> Result<Attempt> {
    let ctx = pass.ctx;
    let producer = Producer::create(ctx.scratch, ctx.launcher)?;
    let deadline = Instant::now()
        .checked_add(ctx.run.timeout)
        .ok_or_else(|| failed(ctx, "the target deadline overflowed"))?;
    stage(runner, pass, filter, &producer.folder, deadline)?;
    let path = producer
        .folder
        .path()
        .to_str()
        .ok_or_else(|| failed(ctx, "the native runner input path is not UTF-8"))?;
    let argv = [exe, wire::COMMAND.into(), path.into()];
    let mut logged = Logged::whole();
    let live = Live::new(sink, &mut logged);
    let reply = observe(ctx, &producer.folder, &argv, deadline, live)?;
    match reply {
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
        }))),
        wire::Reply::Incomplete { reason } => Err(failed(ctx, reason)),
        wire::Reply::Completed {
            exit,
            selected,
            first_failure,
            warning,
        } => {
            let result = Completed {
                exit,
                selected,
                first_failure,
                warning,
                logged,
            };
            Ok(Attempt::Executed(Box::new(result.finish(
                runner,
                pass,
                filter,
                phase,
                &producer.folder,
            ))))
        }
    }
}

fn stage(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    folder: &Folder,
    deadline: Instant,
) -> Result<()> {
    let ctx = pass.ctx;
    let width = crate::test_width(runner.settings.threads, ctx.width);
    let request = wire::Request {
        cargo: build::Cargo::new(ctx, runner.settings),
        deadline: MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| failed(ctx, "the native runner deadline could not be shared"))?,
        case_cap: ctx.case_cap().unwrap_or(ctx.run.timeout),
        width: width as usize,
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

/// Where the scheduler's live case lines go: each result to the sink, and each failure's block
/// to the target log as it ends, so a stop before the receipt keeps it.
struct Live<'a> {
    sink: &'a mut dyn ResultSink,
    logged: &'a mut Logged,
}

impl<'a> Live<'a> {
    fn new(sink: &'a mut dyn ResultSink, logged: &'a mut Logged) -> Self {
        Self { sink, logged }
    }

    /// Takes one case line. Whether it could be read.
    fn case(&mut self, ctx: &RunCtx<'_>, text: &str) -> bool {
        let Ok(event) = serde_json::from_str::<wire::Event>(text) else {
            return false;
        };
        let case = event.case();
        if let Some(message) = &case.message {
            ctx.launcher.note(&format!("{}: {message}", case.id));
        }
        self.logged.case(ctx, &case);
        self.sink.case(case);
        true
    }
}

fn observe(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    argv: &[String],
    deadline: Instant,
    mut live: Live<'_>,
) -> Result<wire::Reply> {
    let mut saw_case = false;
    let mut invalid = false;
    let ended = ctx.launcher.run_delegated(
        argv,
        &crate::rust_runner_env(),
        remaining(ctx, deadline)?,
        &mut |line| {
            let Some(text) = line.strip_prefix(wire::CASE_LINE) else {
                return true;
            };
            saw_case = true;
            invalid |= !live.case(ctx, text);
            false
        },
    );
    let retirement = ctx.launcher.freeze()?;
    let ended = ended?;
    if retirement != Retire::Clean || ended.killed || invalid {
        return Err(failed(
            ctx,
            "the native scheduler did not return complete evidence",
        ));
    }
    receipt(ctx, folder, &ended, saw_case)
}

/// The scheduler's receipt, which must agree with its exit and with whether cases streamed.
fn receipt(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    ended: &crate::process::Ended,
    saw_case: bool,
) -> Result<wire::Reply> {
    let reply: wire::Reply = wire::read(folder, wire::REPLY).map_err(|why| failed(ctx, why))?;
    if ended.exit != Some(reply.exit())
        || (saw_case
            && matches!(
                reply,
                wire::Reply::Unavailable { .. } | wire::Reply::Unbuilt { .. }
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
