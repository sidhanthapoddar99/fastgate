use super::{Finished, Request, pipes};
use firehazard::{
    job::{
        self,
        object::{BasicAccountingInformation, ExtendedLimitInformation, limit},
    },
    process,
};
use std::io::{self, Read, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const HELPER: &str = "__fastgate-native-case";
const READY: u8 = 1;
const TICK: Duration = Duration::from_millis(2);

pub(super) fn verify_allocation(path: Option<&std::path::Path>) -> io::Result<()> {
    if path.is_some() {
        return Err(io::Error::other(
            "Windows does not support cgroup allocations",
        ));
    }
    // This child joins the enclosing Job Object by inheritance. Its own Job Object
    // also covers every process started by the gated supervisor.
    Ok(())
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    let job = job::create_job_object_w(None, ()).map_err(os_error)?;
    let mut limits = ExtendedLimitInformation::default();
    limits.basic_limit_information.limit_flags = limit::KILL_ON_JOB_CLOSE;
    job::set_information_job_object(&job, limits).map_err(os_error)?;
    let started = Instant::now();
    let deadline = started
        .checked_add(request.cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg(HELPER)
        .args(request.argv)
        .current_dir(request.cwd)
        .envs(
            request
                .environment
                .iter()
                .map(|(key, value)| (format!("{}{key}", super::CARRIED), value)),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut gate = child.stdin.take().expect("the case gate is a pipe");
    let stdout = child.stdout.take().expect("case stdout is a pipe");
    let stderr = child.stderr.take().expect("case stderr is a pipe");
    let process = process::OwnedHandle::from(child);
    job::assign_process_to_job_object(&job, &process).map_err(os_error)?;
    let (stdout, stderr) = pipes::output_pipes(stdout, stderr, request.max_output)?;
    let exited = watch(process)?;
    gate.write_all(&[READY])?;
    drop(gate);

    let (exit, ended, timed_out, leaked) = match observe(&job, &exited, deadline, request.grace) {
        Ok(outcome) => outcome,
        Err(error) => {
            job::terminate_job_object(&job, 1).map_err(os_error)?;
            wait_retired(&job, Instant::now() + super::CLEANUP)?;
            return Err(error);
        }
    };
    let accounting =
        job::query_information_job_object::<BasicAccountingInformation>(&job).map_err(os_error)?;
    let peak = job::query_information_job_object::<ExtendedLimitInformation>(&job)
        .map_err(os_error)?
        .peak_job_memory_used;
    let cpu = accounting
        .total_user_time
        .checked_add(accounting.total_kernel_time)
        .and_then(|ticks| ticks.checked_mul(100))
        .map(Duration::from_nanos);
    let read_until = Instant::now() + super::CLEANUP;
    Ok(Finished {
        exit: Some(exit as i32),
        wall: ended.saturating_duration_since(started),
        timed_out,
        leaked,
        survivors: false,
        stdout: pipes::finish(stdout, read_until)?,
        stderr: pipes::finish(stderr, read_until)?,
        cpu,
        peak_bytes: u64::try_from(peak).ok(),
    })
}

type Exit = io::Result<(u32, Instant)>;

fn watch(process: process::OwnedHandle) -> io::Result<Receiver<Exit>> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("case exit".into())
        .spawn(move || {
            let _ = send.send(
                process::wait_for_process(&process)
                    .map_err(os_error)
                    .map(|status| (status, Instant::now())),
            );
        })?;
    Ok(receive)
}

fn observe(
    job: &job::OwnedHandle,
    exited: &Receiver<Exit>,
    deadline: Instant,
    grace: Duration,
) -> io::Result<(u32, Instant, bool, bool)> {
    let mut ended = None;
    loop {
        if ended.is_none() {
            ended = match exited.try_recv() {
                Ok(exit) => Some(exit?),
                Err(TryRecvError::Empty) => None,
                Err(error) => return Err(io::Error::other(error)),
            };
        }
        let active = job::query_information_job_object::<BasicAccountingInformation>(job)
            .map_err(os_error)?
            .active_processes;
        let now = Instant::now();
        let timed_out = ended.map_or(now >= deadline, |(_, end)| end >= deadline);
        if active == 0 {
            let (status, end) = exit_value(ended, exited)?;
            return Ok((status, end, end >= deadline, false));
        }
        if timed_out || ended.is_some_and(|(_, end)| now >= end + grace) {
            job::terminate_job_object(job, 1).map_err(os_error)?;
            wait_retired(job, now + super::CLEANUP)?;
            let (status, end) = exit_value(ended, exited)?;
            return Ok((status, end, timed_out, !timed_out));
        }
        std::thread::sleep(TICK);
    }
}

fn exit_value(ended: Option<(u32, Instant)>, exited: &Receiver<Exit>) -> Exit {
    if let Some(outcome) = ended {
        return Ok(outcome);
    }
    exited
        .recv_timeout(super::CLEANUP)
        .map_err(io::Error::other)?
}

fn wait_retired(job: &job::OwnedHandle, deadline: Instant) -> io::Result<()> {
    loop {
        let active = job::query_information_job_object::<BasicAccountingInformation>(job)
            .map_err(os_error)?
            .active_processes;
        if active == 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("the case Job Object did not retire"));
        }
        std::thread::sleep(TICK);
    }
}

pub(super) fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    Some(match gated(args) {
        Ok(exit) => std::process::exit(exit),
        Err(error) => {
            eprintln!("fastgate: native case launch failed: {error}");
            ExitCode::from(125)
        }
    })
}

fn gated(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<i32> {
    let mut go = [0];
    io::stdin().read_exact(&mut go)?;
    if go != [READY] {
        return Err(io::Error::other(
            "the case supervisor was not admitted to its job",
        ));
    }
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let env = std::env::vars_os().filter_map(|(key, value)| {
        key.to_str()?
            .strip_prefix(super::CARRIED)
            .map(|key| (key.to_owned(), value))
    });
    let status = Command::new(program)
        .args(args)
        .envs(env)
        .stdin(Stdio::null())
        .status()?;
    status
        .code()
        .ok_or_else(|| io::Error::other("the case has no exit code"))
}

fn os_error(error: firehazard::Error) -> io::Error {
    io::Error::other(format!("{error:?}"))
}
