//! Assemble the bundled runner's inputs and supervise the scheduler under the target launcher.

pub(super) mod build;
pub(super) mod native;
mod profile;
mod results;
mod wire;

use super::capacity::Plan;
use super::{BUILD_FAILED, NextestRunner, Pass, Schedule};
use crate::contract::{Executed, Filter, Listing, ResultSink, RunCtx, RunEnd, ToolObservation};
use crate::folder::{Folder, Producer};
use crate::process::Retire;
use crate::session::{Move, Phase};
use fastgate_diag::{Diagnostic, Result, codes::run as code};
use fastgate_process::deadline::MonotonicDeadline;
use std::time::{Duration, Instant};

pub(super) enum Attempt {
    Executed(Box<Executed>),
    Unavailable(String),
}

pub(super) fn execute(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    capacity: Option<Plan>,
) -> Attempt {
    if !pass.ctx.launcher.scoped() {
        return Attempt::Unavailable("the target has no verified cgroup".into());
    }
    if pass.ctx.launcher.has_sealed_writes() {
        return Attempt::Unavailable(
            "the sealed write boundary does not allow delegated case cgroups".into(),
        );
    }
    let exe = match std::env::current_exe()
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
    {
        Some(exe) => exe,
        None => {
            return Attempt::Unavailable(
                "the bundled scheduler's executable is unavailable".into(),
            );
        }
    };
    match supervised(runner, pass, filter, phase, sink, exe, capacity) {
        Ok(attempt) => attempt,
        Err(fault) => Attempt::Executed(Box::new(Executed::stopped(*fault))),
    }
}

fn supervised(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    exe: String,
    capacity: Option<Plan>,
) -> Result<Attempt> {
    let ctx = pass.ctx;
    let deadline = Instant::now()
        .checked_add(ctx.run.timeout)
        .ok_or_else(|| failed(ctx, "the target deadline overflowed"))?;
    let producer = Producer::create(ctx.scratch, ctx.launcher)?;
    stage(runner, pass, filter, &producer.folder, deadline, capacity)?;
    let path = producer
        .folder
        .path()
        .to_str()
        .ok_or_else(|| failed(ctx, "the native runner input path is not UTF-8"))?;
    let argv = [exe, wire::COMMAND.into(), path.into()];
    let reply = observe(ctx, &producer.folder, &argv, deadline, sink)?;
    match reply {
        wire::Reply::Unavailable { reason } => Ok(Attempt::Unavailable(reason)),
        wire::Reply::Unbuilt { reason } => Ok(Attempt::Executed(Box::new(Executed {
            inventory: Listing::Unbuilt(*super::fault::failed(ctx, &reason, Some(BUILD_FAILED))),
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
    capacity: Option<Plan>,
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
    let retirement = ctx.launcher.freeze()?;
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

struct Completed {
    exit: i32,
    selected: Vec<crate::CaseId>,
    first_failure: Option<crate::CaseId>,
    warning: Option<String>,
}

impl Completed {
    fn finish(
        self,
        runner: &NextestRunner<'_>,
        pass: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        folder: &Folder,
    ) -> Executed {
        let mut faults = Vec::new();
        let report = results::report(pass, folder, &mut faults);
        super::log_report(pass.ctx, None, &report);
        let mut cases = match runner.schedule {
            Schedule::Around(ids) => ids.to_vec(),
            _ => self.selected,
        };
        if matches!(runner.schedule, Schedule::FailFast)
            && let Some(first) = self.first_failure
        {
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            cases = results::reconcile(
                pass,
                cases,
                filter,
                phase,
                Some(first),
                &report,
                &mut faults,
            );
        }
        let warnings = self
            .warning
            .into_iter()
            .map(|why| Diagnostic::warning(&code::NEXTEST_CONFIG, pass.ctx.launcher.redact(&why)))
            .collect();
        Executed {
            inventory: Listing::Cases(cases),
            tool: tool(),
            end: Some(RunEnd {
                exit: Some(self.exit),
                killed: false,
                report,
                crashed: false,
                no_cases: self.exit == super::NO_TESTS_RUN,
            }),
            faults,
            warnings,
            prior_attempts: Vec::new(),
        }
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read(format!("fastgate nextest {}", profile::VERSION))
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

fn failed(ctx: &RunCtx<'_>, why: impl AsRef<str>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "target `{}`: {}; see {}",
            ctx.target,
            ctx.launcher.redact(why.as_ref()),
            ctx.launcher.log_path().display()
        ),
    ))
}
