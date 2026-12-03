//! The hook as the command of its own lease's scope, for a caller outside that scope, such as a
//! supervisor with nothing else left to run. fastgate's launcher starts it, keeps the floor and
//! ends its whole tree on a cancel. The wait proves that the tree retired before the end is
//! judged, so the hook keeps the lane worker's time limit, log, redaction and exit mapping.

#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the supervisor's all-hit gate is its caller")
)]

use super::super::{plan::Mode, supervisor::fault};
use super::{
    Hook, log,
    verdict::{self, Ending, Ran},
};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_process::{deadline::MonotonicDeadline, process::capture::Failed};
use fastgate_queue::{
    Ended, Finished, Launch, Lease,
    launch::{Interrupt, StartWait},
};
use std::ffi::OsString;
use std::process::Stdio;
use std::time::Duration;

/// What the lane worker's capture reports when a process outlived the hook.
const LEFT_BEHIND: &str = "a process or its output survived the launcher";

/// Runs the declared hook as `lease`'s own command, with its output in the lease's queue log, and
/// judges its end as the lane worker judges it. `lease` must be this process's own grant. A
/// project that declares no hook gets `outcome` back, and nothing starts.
pub(in crate::commands::gate) fn run(
    outcome: Outcome,
    loaded: &Loaded,
    lease: &mut Lease,
    mode: &Mode<'_>,
    base: Option<&str>,
    interrupt: &Interrupt,
) -> Result<Outcome, Failure> {
    let Some(hook) = Hook::declared(loaded, mode, base)? else {
        return Ok(outcome);
    };
    let limit = fastgate_config::DEFAULT_TIMEOUT;
    within(outcome, &hook, lease, interrupt, limit)
}

/// The hook's run under `limit`, counted from the start of its launch, as the lane worker counts
/// it from the start of its capture.
pub(super) fn within(
    outcome: Outcome,
    hook: &Hook<'_>,
    lease: &mut Lease,
    interrupt: &Interrupt,
    limit: Duration,
) -> Result<Outcome, Failure> {
    if !lease.has_owned_scope() {
        return Err(fault(
            "gate-check runs as a scope's command only under a lease of its own",
        ));
    }
    let cutoff = MonotonicDeadline::after(limit)
        .ok_or_else(|| fault("gate-check's time limit is past the clock's range"))?;
    let log = lease.store().output_path(lease.run());
    let (capture, streams) = log::start(&log, hook.argv)?;
    let finished = launch(hook, lease, streams, cutoff, interrupt);
    let ran = Ran {
        log: &log,
        body: body_time(&finished),
        ending: ending(finished, cutoff, limit, interrupt),
        capture: log::finish(capture),
    };
    Ok(verdict::judge(outcome, ran, &hook.loaded.config))
}

fn body_time(finished: &fastgate_diag::Result<Option<Finished>>) -> Option<Duration> {
    match finished {
        Ok(Some(run)) => run
            .payload_timing
            .map(|timing| timing.elapsed())
            .or(match run.ended {
                Ended::NotRun(_) | Ended::Cancelled(None) => Some(Duration::ZERO),
                _ => None,
            }),
        Ok(None) => Some(Duration::ZERO),
        Err(_) => None,
    }
}

/// Starts the hook through the lease's launcher and waits for its tree to retire. `None` when a
/// cancel came before it started.
fn launch(
    hook: &Hook<'_>,
    lease: &mut Lease,
    [out, err]: [Stdio; 2],
    cutoff: MonotonicDeadline,
    interrupt: &Interrupt,
) -> fastgate_diag::Result<Option<Finished>> {
    let argv: Vec<OsString> = hook.argv.iter().map(OsString::from).collect();
    // The owned launcher prepares and accounts for TMPDIR and its scratch registry. Capture
    // streams through a socket into the queue log, so this caller has no capture scratch to add.
    let wait = StartWait::LiveUntil(cutoff);
    let launched = lease.launch_observed(&argv, wait, interrupt, |command| {
        hook.configure(command);
        command.stdin(Stdio::null()).stdout(out).stderr(err);
    })?;
    match launched {
        Launch::Started(started) => started
            .wait_observed_until(cutoff, interrupt, |_| {})
            .map(Some),
        Launch::Cancelled => Ok(None),
    }
}

/// How the run ended, in the terms the lane worker's capture reports: the gate's interrupt first,
/// then a run that cannot be told or was not retired, then the time limit, then the hook's exit.
fn ending(
    finished: fastgate_diag::Result<Option<Finished>>,
    cutoff: MonotonicDeadline,
    limit: Duration,
    interrupt: &Interrupt,
) -> Ending {
    let timed_out = || format!("{:?}", Failed::Timeout(limit));
    match finished {
        _ if interrupt.requested() => Ending::Interrupted(finished.err().map(|fault| fault.cause)),
        Err(fault) if cutoff.expired() => {
            Ending::Unsettled(format!("{}. {}", timed_out(), fault.cause))
        }
        Err(fault) => Ending::Unsettled(fault.cause),
        Ok(None) if cutoff.expired() => Ending::Unsettled(timed_out()),
        Ok(None) => Ending::Unsettled("a cancel came before gate-check started".into()),
        Ok(Some(finished))
            if finished
                .payload_timing
                .is_some_and(|time| !time.exited_before(cutoff)) =>
        {
            Ending::Unsettled(timed_out())
        }
        Ok(Some(finished)) if finished.left > 0 => {
            Ending::Unsettled(format!("{:?}", Failed::Incomplete(LEFT_BEHIND.into())))
        }
        Ok(Some(finished)) => match finished.ended {
            Ended::Exited(status) if finished.payload_timing.is_some() => {
                Ending::Exited(status.code())
            }
            Ended::Exited(_) => {
                Ending::Unsettled("the launcher did not record the hook's exit time".into())
            }
            Ended::Cancelled(None) | Ended::NotRun(_) if cutoff.expired() => {
                Ending::Unsettled(timed_out())
            }
            Ended::Cancelled(_) => {
                Ending::Unsettled("a cancel stopped gate-check before it finished".into())
            }
            Ended::NotRun(why) => Ending::Unsettled(format!("{:?}", Failed::Start(why))),
            Ended::Retired(why) => Ending::Unsettled(format!("{:?}", Failed::Incomplete(why))),
        },
    }
}
