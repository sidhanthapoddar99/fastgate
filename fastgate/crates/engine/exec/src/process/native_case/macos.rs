//! A separate Darwin process group for each case, pinned until retirement: the darwin backend's
//! case group, whose tracker, footprint samples and census the case supervisor shares.

use super::{Finished, Outcome, Request, Waiting, pipes};
use crate::isolation::darwin::group::Group;
use crate::isolation::stop::StopStep;
use crate::process::{Retire, owned};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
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
    let supervisor = super::supervisor_command(&request, &report)?;
    run_supervisor(supervisor, &report, limit, request.max_output, request.stop)
}

fn run_supervisor(
    mut supervisor: Command,
    report: &Path,
    limit: Instant,
    max_output: usize,
    requested: Option<&dyn Fn() -> bool>,
) -> io::Result<Finished> {
    fastgate_base::started::count();
    let mut child = fastgate_base::launch::locked(|| supervisor.spawn())?;
    let _control = child
        .stdin
        .take()
        .expect("the supervisor has a control pipe");
    let stop = |child: &mut std::process::Child| {
        super::transport::stop_supervisor(child, super::CLEANUP, report, owned::block_launches)
    };
    let pipes = pipes::output_pipes(
        child.stdout.take().expect("case stdout is a pipe"),
        child.stderr.take().expect("case stderr is a pipe"),
        max_output,
    );
    let (stdout, stderr) = match pipes {
        Ok(pipes) => pipes,
        Err(error) => {
            stop(&mut child)?;
            return Err(error);
        }
    };
    let exit = loop {
        if owned::stopping() {
            stop(&mut child)?;
            return Err(io::ErrorKind::Interrupted.into());
        }
        if requested.is_some_and(|stop| stop()) {
            stop(&mut child)?;
            return Err(super::stopped());
        }
        if let Some(exit) = child.try_wait().inspect_err(|_| owned::block_launches())? {
            break exit;
        }
        if Instant::now() >= limit {
            // Ask the helper to retire its own group before it exits.
            owned::block_launches();
            stop(&mut child)?;
            return Err(io::Error::other(
                "case supervisor exceeded the retirement deadline",
            ));
        }
        std::thread::sleep(TICK);
    };
    if !exit.success() {
        owned::block_launches();
        // The supervisor wrote its reason last; output it cannot finish leaves the status alone.
        let stderr = pipes::finish(stderr, Instant::now() + super::CLEANUP).unwrap_or_default();
        return Err(super::supervisor_failed(exit, &stderr));
    }
    let outcome = super::report::read(report).inspect_err(|_| owned::block_launches())?;
    if outcome.survivors {
        owned::block_launches();
    }
    let read_until = Instant::now() + super::CLEANUP;
    let stdout = pipes::finish(stdout, read_until)?;
    let stderr = pipes::finish(stderr, read_until)?;
    Ok(super::finished(outcome, stdout, stderr))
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
    let (needs_stop, left) = match &ended {
        Ok(false) => {
            let mut waiting = Waiting::new(grace);
            let until = Instant::now() + grace;
            let gone = drain(&mut group, until, &interrupted, &mut waiting)?;
            let retired = if gone { Retire::Clean } else { Retire::Killed };
            (!gone, waiting.over(retired))
        }
        Ok(true) | Err(_) => (true, None),
    };
    let survivors = if needs_stop {
        group.stop(StopStep::Hard).map_err(io::Error::other)?;
        group.retire(Instant::now() + super::CLEANUP)?.is_err()
    } else {
        false
    };
    // Retirement records the final leader status, including a leader
    // still running when the stop signal was sent.
    let raw_status = group
        .try_wait()?
        .ok_or_else(|| io::Error::other("the case has no verified exit status"))?
        .into_raw();
    let timed_out =
        super::transport::timed_out(ended, interrupted.load(Ordering::Acquire), survivors)?;
    let (cpu, peak) = super::unix_usage();
    Ok(Outcome {
        raw_status,
        wall,
        timed_out,
        leaked: !timed_out && needs_stop,
        left,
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

fn drain(
    tree: &mut Group,
    deadline: Instant,
    flag: &AtomicBool,
    waiting: &mut Waiting,
) -> io::Result<bool> {
    let poll = Duration::from_millis(25);
    loop {
        if interrupted(flag)? {
            return Ok(false);
        }
        if tree.retire((Instant::now() + poll).min(deadline))?.is_ok() {
            return Ok(true);
        }
        waiting.look(|| tree.others());
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

fn interrupted(flag: &AtomicBool) -> io::Result<bool> {
    Ok(flag.load(Ordering::Relaxed) || !super::parent_present()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_requested_native_stop_allows_the_next_case() {
        const CHILD: &str = "FG_TEST_DARWIN_CASE_REPORT";
        if let Some(path) = std::env::var_os(CHILD) {
            let argv = [
                path,
                "15000000000".into(),
                "100000000".into(),
                "0".into(),
                "sh".into(),
                "-c".into(),
                std::env::var_os("FG_TEST_DARWIN_CASE_SCRIPT").unwrap(),
            ];
            super::super::supervise(argv.into_iter()).unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report");
        let ready = || dir.path().join("ready").exists();
        let run = |script: &str, stop: Option<&dyn Fn() -> bool>| {
            assert!(!owned::launches_blocked());
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.current_dir(dir.path())
                .args(["--exact", "process::native_case::unix::tests::a_requested_native_stop_allows_the_next_case"])
                .env(CHILD,&report).env("FG_TEST_DARWIN_CASE_SCRIPT",script)
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            run_supervisor(
                cmd,
                &report,
                Instant::now() + Duration::from_secs(25),
                65536,
                stop,
            )
        };
        let stopped = run(
            "touch ready && exec python3 -c 'import signal;signal.pause()'",
            Some(&ready),
        );
        assert_eq!(stopped.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert_eq!(run("exit 0", None).unwrap().exit, Some(0));
    }
}
