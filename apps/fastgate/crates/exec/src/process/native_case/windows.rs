use super::{Finished, Request, pipes};
use crate::supervisor::{self, Retirement, Tree};
use std::ffi::{OsStr, OsString};
use std::io;
use std::process::{ExitCode, Stdio};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(2);

pub(super) fn verify_allocation(path: Option<&std::path::Path>) -> io::Result<()> {
    if path.is_some() {
        return Err(io::Error::other(
            "Windows does not support cgroup allocations",
        ));
    }
    Ok(())
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    let (program, args) = request
        .argv
        .split_first()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let args: Vec<_> = args.iter().map(OsString::from).collect();
    let mut command = if request.isolated_environment {
        let search = request
            .environment
            .iter()
            .find_map(|(name, value)| name.eq_ignore_ascii_case("PATH").then_some(value.as_str()))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "PATH is not set"))?;
        let mut command =
            supervisor::command_with_path(program, &args, request.cwd, OsStr::new(search))?;
        command.env_clear();
        command
    } else {
        supervisor::command(OsStr::new(program), &args)?
    };
    command
        .current_dir(request.cwd)
        .envs(request.environment.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let deadline = started
        .checked_add(request.cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    // The case Job nests in the target's Job. The enclosing declared cap charges
    // the Cargo build and every live case together.
    let mut tree = Tree::spawn(&mut command, None)?;
    let (stdout, stderr) = pipes::output_pipes(
        tree.stdout.take().expect("case stdout is a pipe"),
        tree.stderr.take().expect("case stderr is a pipe"),
        request.max_output,
    )?;
    let (ended, timed_out) = loop {
        let now = Instant::now();
        if tree.try_wait()?.is_some() {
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
    let leaked = !timed_out && tree.retire(grace)? != Retirement::Proved;
    if timed_out || leaked {
        tree.stop()?;
        if tree.retire(Instant::now() + super::CLEANUP)? != Retirement::Proved {
            return Err(io::Error::other("the case Job Object did not retire"));
        }
    }
    let usage = tree.usage();
    let read_until = Instant::now() + super::CLEANUP;
    Ok(Finished {
        exit: tree.try_wait()?.and_then(|status| status.code()),
        wall: ended.saturating_duration_since(started),
        timed_out,
        leaked,
        survivors: false,
        stdout: pipes::finish(stdout, read_until)?,
        stderr: pipes::finish(stderr, read_until)?,
        cpu: usage.cpu,
        peak_bytes: usage.peak_bytes,
    })
}

pub(super) fn dispatch() -> Option<ExitCode> {
    supervisor::dispatch()
}
