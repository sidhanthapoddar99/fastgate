//! A separate Darwin process group for each case, pinned until retirement.
//! Descendants that deliberately change groups are outside Darwin's group guarantee.

use super::{Finished, Outcome, Request, pipes};
use libproc::processes::{ProcFilter, pids_by_type};
use nix::errno::Errno;
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use rustix::process::{Pid as RustPid, WaitId, WaitIdOptions, waitid};
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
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
    let mut child = super::supervisor_command(&request, &report)?.spawn()?;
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
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if Instant::now() >= limit {
            // Ask the helper to retire its own group before it exits.
            stop_supervisor(&mut child, pid)?;
            return Err(io::Error::other(
                "case supervisor exceeded the retirement deadline",
            ));
        }
        std::thread::sleep(TICK);
    };
    if !exit.success() {
        return Err(io::Error::other(format!(
            "case supervisor ended with {exit}"
        )));
    }
    let outcome = super::read_report(&report)?;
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
    let mut child = command.process_group(0).spawn()?;
    let group = child.id();
    let pid = Pid::from_raw(group as i32);
    let ended = watch(group, deadline, &interrupted);
    let wall = started.elapsed();
    let result = ended.and_then(|timed_out| {
        if timed_out {
            Ok((true, false))
        } else {
            grace_for(group, grace, &interrupted).map(|leaked| (false, leaked))
        }
    });
    if !matches!(result, Ok((false, false))) {
        stop(pid)?;
        let deadline = Instant::now() + super::CLEANUP;
        while !group_empty(group)? {
            if Instant::now() >= deadline {
                return Err(io::Error::other("the case process group did not retire"));
            }
            std::thread::sleep(TICK);
        }
    }
    let raw_status = child.wait()?.into_raw();
    let (timed_out, leaked) = result?;
    let (cpu, peak_bytes) = super::unix_usage();
    Ok(Outcome {
        raw_status,
        wall,
        timed_out,
        leaked,
        survivors: false,
        cpu,
        peak_bytes,
    })
}

fn watch(pid: u32, deadline: Instant, interrupted: &AtomicBool) -> io::Result<bool> {
    let pid = RustPid::from_raw(pid as i32).expect("child PID");
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    loop {
        if interrupted.load(Ordering::Relaxed) || !super::parent_present()? {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match waitid(WaitId::Pid(pid), flags) {
            Ok(Some(_)) => return Ok(false),
            Err(rustix::io::Errno::INTR) | Ok(None) => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Ok(true);
        }
        std::thread::sleep(TICK);
    }
}

fn grace_for(group: u32, grace: Duration, interrupted: &AtomicBool) -> io::Result<bool> {
    let deadline = Instant::now() + grace;
    while !group_empty(group)? {
        if interrupted.load(Ordering::Relaxed) || !super::parent_present()? {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if Instant::now() >= deadline {
            return Ok(true);
        }
        std::thread::sleep(TICK);
    }
    Ok(false)
}

fn group_empty(group: u32) -> io::Result<bool> {
    // The unreaped leader pins the group number even after all descendants exit.
    pids_by_type(ProcFilter::ByProgramGroup { pgrpid: group })
        .map(|pids| pids.into_iter().all(|pid| pid == group))
}

fn stop(group: Pid) -> io::Result<()> {
    match signal::killpg(group, Signal::SIGKILL) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
