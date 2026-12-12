//! A separate Darwin process group for each case, pinned until retirement: the darwin backend's
//! case group, whose tracker, footprint samples and census the case supervisor shares.

use super::{Finished, Outcome, Request, pipes};
use crate::isolation::darwin::group::Group;
use crate::isolation::stop::StopStep;
use crate::process::owned;
use nix::errno::Errno;
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(2);

pub(super) fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    if path.is_some() {
        return Err(io::Error::other(
            "Darwin does not support cgroup allocations",
        ));
    }
    Ok(())
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    let report = request.evidence.join(super::REPORT);
    let limit = Instant::now()
        .checked_add(request.cap)
        .and_then(|end| end.checked_add(request.grace + super::CLEANUP))
        .ok_or_else(|| io::Error::other("case deadline overflow"))?;
    let mut supervisor = super::supervisor_command(&request, &report)?;
    let mut child = fastgate_base::launch::locked(|| supervisor.spawn())?;
    let _control = child
        .stdin
        .take()
        .expect("the supervisor has a control pipe");
    let pid = Pid::from_raw(child.id() as i32);
    let pipes = pipes::output_pipes(
        child.stdout.take().expect("case stdout is a pipe"),
        child.stderr.take().expect("case stderr is a pipe"),
        request.max_output,
    );
    let (stdout, stderr) = match pipes {
        Ok(pipes) => pipes,
        Err(error) => {
            stop_supervisor(&mut child, pid)?;
            return Err(error);
        }
    };
    let exit = loop {
        if owned::stopping() {
            stop_supervisor(&mut child, pid)?;
            return Err(io::ErrorKind::Interrupted.into());
        }
        if request.stop.is_some_and(|stop| stop()) {
            stop_supervisor(&mut child, pid)?;
            return Err(super::stopped());
        }
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if Instant::now() >= limit {
            // Ask the helper to retire its own group before it exits.
            owned::block_launches();
            stop_supervisor(&mut child, pid)?;
            return Err(io::Error::other(
                "case supervisor exceeded the retirement deadline",
            ));
        }
        std::thread::sleep(TICK);
    };
    if !exit.success() {
        owned::block_launches();
        return Err(io::Error::other(format!(
            "case supervisor ended with {exit}"
        )));
    }
    let outcome = super::report::read(&report).inspect_err(|_| owned::block_launches())?;
    if outcome.survivors {
        owned::block_launches();
    }
    let read_until = Instant::now() + super::CLEANUP;
    let stdout = pipes::finish(stdout, read_until)?;
    let stderr = pipes::finish(stderr, read_until)?;
    Ok(Finished {
        exit: ExitStatus::from_raw(outcome.raw_status).code(),
        wall: outcome.wall,
        timed_out: outcome.timed_out,
        leaked: outcome.leaked,
        survivors: outcome.survivors,
        stdout,
        stderr,
        cpu: outcome.cpu,
        peak_bytes: outcome.peak_bytes,
    })
}

fn stop_supervisor(child: &mut std::process::Child, pid: Pid) -> io::Result<()> {
    match signal::kill(pid, Signal::SIGTERM) {
        Ok(()) | Err(Errno::ESRCH) => {}
        Err(error) => return Err(error.into()),
    }
    let limit = Instant::now() + super::CLEANUP;
    while child.try_wait()?.is_none() {
        if Instant::now() >= limit {
            return Err(io::Error::other("the case supervisor did not retire"));
        }
        std::thread::sleep(TICK);
    }
    Ok(())
}

pub(super) fn supervise(
    command: &mut Command,
    cap: Duration,
    grace: Duration,
) -> io::Result<Outcome> {
    let interrupted = Arc::new(AtomicBool::new(false));
    let _signal =
        signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&interrupted))?;
    let started = Instant::now();
    let deadline = started
        .checked_add(cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    if !super::parent_present()? {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut group = Group::spawn(command, None)?;
    let ended = wait(&mut group, deadline, &interrupted);
    let wall = started.elapsed();
    let needs_stop = match &ended {
        Ok(false) => !drain(&mut group, Instant::now() + grace, &interrupted)?,
        Ok(true) | Err(_) => true,
    };
    // Read the exit before the group is retired, because retiring it reaps the leader.
    let mut status = group.try_wait()?;
    let survivors = if needs_stop {
        group.stop(StopStep::Hard).map_err(io::Error::other)?;
        status = status.or(group.try_wait()?);
        group.retire(Instant::now() + super::CLEANUP)?.is_err()
    } else {
        false
    };
    let raw_status = status
        .ok_or_else(|| io::Error::other("the case has no verified exit status"))?
        .into_raw();
    let timed_out = ended?;
    let (cpu, peak) = super::unix_usage();
    Ok(Outcome {
        raw_status,
        wall,
        timed_out,
        leaked: !timed_out && needs_stop,
        survivors,
        cpu,
        peak_bytes: peak.max(group.watch().peak()),
    })
}

fn wait(tree: &mut Group, deadline: Instant, flag: &AtomicBool) -> io::Result<bool> {
    loop {
        if interrupted(flag)? {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if tree.try_wait()?.is_some() {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Ok(true);
        }
        std::thread::sleep(TICK);
    }
}

fn drain(tree: &mut Group, deadline: Instant, flag: &AtomicBool) -> io::Result<bool> {
    let poll = Duration::from_millis(25);
    loop {
        if interrupted(flag)? {
            return Ok(false);
        }
        if tree.retire((Instant::now() + poll).min(deadline))?.is_ok() {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

fn interrupted(flag: &AtomicBool) -> io::Result<bool> {
    Ok(flag.load(Ordering::Relaxed) || !super::parent_present()?)
}
