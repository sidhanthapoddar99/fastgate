//! A native case on Windows: the case runs in a Job of its own, which it is in from its first
//! instruction and which nests in the target's Job, so the target's commit cap charges every live
//! case together. The case is proved gone when the kernel counts no process in its Job.

use super::{Finished, Request, pipes};
use crate::isolation::job::os::{Asked, Job};
use crate::isolation::job::start::{Plan, spawn};
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(2);

pub(super) fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    if path.is_some() {
        return Err(io::Error::other(
            "Windows does not support cgroup allocations",
        ));
    }
    Ok(())
}

/// Whether the Job holds no process once `deadline` passes, polling until then.
fn retired(job: &Job, deadline: Instant) -> io::Result<bool> {
    loop {
        if job.active()? == 0 {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(left.min(TICK));
    }
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    let (program, args) = request
        .argv
        .split_first()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let (job, _) = Job::create(None, Asked::default())?;
    let plan = Plan {
        program: Path::new(program),
        args,
        env: request.environment,
        cwd: Some(request.cwd),
    };
    let started = Instant::now();
    let deadline = started
        .checked_add(request.cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    let mut child = spawn(&job, &plan)?;
    let (stdout, stderr) = pipes::output_pipes(
        child.stdout.take().expect("case stdout is a pipe"),
        child.stderr.take().expect("case stderr is a pipe"),
        request.max_output,
    )?;
    child.resume()?;
    let (ended, timed_out) = loop {
        let now = Instant::now();
        if child.try_wait()?.is_some() {
            break (now, now >= deadline);
        }
        if now >= deadline {
            break (now, true);
        }
        std::thread::sleep(TICK.min(deadline.saturating_duration_since(now)));
    };
    let grace = ended
        .checked_add(request.grace)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let leaked = !timed_out && !retired(&job, grace)?;
    if timed_out || leaked {
        job.terminate()?;
        if !retired(&job, Instant::now() + super::CLEANUP)? {
            return Err(io::Error::other("the case Job Object did not retire"));
        }
    }
    let read_until = Instant::now() + super::CLEANUP;
    Ok(Finished {
        exit: child
            .try_wait()?
            .map(|code| i32::from_ne_bytes(code.to_ne_bytes())),
        wall: ended.saturating_duration_since(started),
        timed_out,
        leaked,
        survivors: false,
        stdout: pipes::finish(stdout, read_until)?,
        stderr: pipes::finish(stderr, read_until)?,
        cpu: job.cpu().ok(),
        peak_bytes: job.peak_commit().ok(),
    })
}

pub(super) fn dispatch() -> Option<ExitCode> {
    crate::supervisor::dispatch()
}
