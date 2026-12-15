//! A native case on Windows runs as the one producer of a case home: its Job nests in the Job of
//! the home that asked for it, so that home's commit cap charges every live case together. The
//! case sits in its Job from its first instruction, and it is proved gone when the kernel counts
//! no process in its Job.

use super::{Finished, Request};
use crate::process::Retire;
use crate::process::capture::ByteBudget;
use crate::process::drain::{self, Limits, Termination};
use crate::producer::{Cpu, Gate, Home, Sharing, Spec};
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(super) fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    if path.is_some() {
        return Err(io::Error::other(
            "Windows does not support cgroup allocations",
        ));
    }
    Ok(())
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    static CASES: AtomicUsize = AtomicUsize::new(0);
    let limits = Limits {
        cap: Some(request.cap),
        grace: request.grace,
    };
    limits.check().map_err(io::Error::other)?;
    let started = Instant::now();
    let deadline = started
        .checked_add(request.cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    let home = request
        .home
        .case(CASES.fetch_add(1, Ordering::Relaxed), deadline)
        .map_err(io::Error::other)?;
    let spec = Spec {
        argv: request.argv,
        env: request.environment.to_vec(),
        unexported: &[],
        // The case's whole environment is named in the request, so there is nothing to remove.
        removed: &[],
        isolated: true,
        cwd: request.cwd,
        marker: request.evidence.join("ready"),
    };
    let mut placed = |_: u32| Ok(());
    let mut gate = Gate {
        deadline: Some(deadline),
        check: None,
        placed: &mut placed,
    };
    let producer = home
        .start(&spec, &mut gate)
        .map_err(|error| io::Error::other(error.cause))?;
    // The case is placed before its workload runs, so a kill always meets the workload.
    let mut kill = || home.kill().is_ok();
    let mut watch = request.stop.map(super::watch);
    let drained = drain::capture(
        producer,
        &limits,
        started,
        ByteBudget::new(request.max_output),
        &mut kill,
        watch
            .as_mut()
            .map(|watch| watch as &mut dyn FnMut() -> drain::Observation),
    );
    let mut seen = match drained {
        Ok(seen) => seen,
        Err(failure) => {
            retire(&home, vec![failure.child])?;
            return Err(io::Error::other(failure.why));
        }
    };
    let Some(leader) = seen.child.take() else {
        // The exit watcher still owns the leader, so the Job cannot be shown empty.
        let _ = home.kill();
        crate::process::owned::block_launches();
        return Err(io::Error::other("the case's exit could not be confirmed"));
    };
    let retired = retire(&home, vec![leader])?;
    if seen.termination == Termination::Stopped {
        return Err(super::stopped());
    }
    if let Some(why) = seen.unread.take().or(seen.unseen.take()) {
        return Err(io::Error::other(why));
    }
    let timed_out = matches!(
        seen.termination,
        Termination::StartupCap | Termination::WorkloadCap
    );
    let leaked = !timed_out
        && (seen.termination == Termination::PipeGrace
            || seen.abandoned
            || retired == Retire::Killed);
    let [stdout, stderr] = seen.take_captured();
    Ok(Finished {
        opened: None,
        exit: seen.exit,
        signal: None,
        wall: seen.wall.unwrap_or_else(|| started.elapsed()),
        timed_out,
        killed: false,
        leaked,
        survivors: false,
        stdout,
        stderr,
        cpu: match home.cpu() {
            Cpu::Usec(usec) => Some(Duration::from_micros(usec)),
            Cpu::Unknown | Cpu::Absent => None,
        },
        peak_bytes: home.sample().peak_bytes,
    })
}

/// Reaps the case and proves its Job empty, ending what outlived the grace. A Job that cannot be
/// shown empty fails the case, and the home has already blocked later starts.
fn retire(home: &Home, exited: Vec<crate::producer::Exited>) -> io::Result<Retire> {
    let retired = home.retire(exited, Sharing::Exclusive);
    match (retired.retire, retired.fault) {
        (Retire::Unknown, fault) => {
            Err(io::Error::other(fault.unwrap_or_else(|| {
                "the case Job Object did not retire".into()
            })))
        }
        (_, Some(why)) => Err(io::Error::other(why)),
        (retire, None) => Ok(retire),
    }
}

/// No helper process runs a Windows case: each starts inside its Job directly.
pub(super) fn dispatch() -> Option<ExitCode> {
    None
}
