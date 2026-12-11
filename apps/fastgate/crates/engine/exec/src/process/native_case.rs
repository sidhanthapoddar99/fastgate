//! One native case inside an already verified workload allocation.

#[cfg(target_os = "macos")]
mod pipes;
#[cfg(target_os = "linux")]
mod unix;
#[cfg(target_os = "macos")]
#[path = "native_case/macos.rs"]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use super::{capture::ByteBudget, drain};
#[cfg(unix)]
use fastgate_base::env::NATIVE_CASE_ENV_PREFIX;
#[cfg(target_os = "linux")]
use fastgate_base::reaper;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

#[cfg(unix)]
const HELPER: &str = "__fastgate-native-case";
#[cfg(unix)]
const REPORT: &str = "process-outcome";
#[cfg(unix)]
const CLEANUP: Duration = Duration::from_secs(6);

pub struct Finished {
    pub exit: Option<i32>,
    pub wall: Duration,
    pub timed_out: bool,
    pub leaked: bool,
    pub survivors: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub cpu: Option<Duration>,
    pub peak_bytes: Option<u64>,
}

#[cfg(unix)]
#[derive(Clone, Copy)]
struct Outcome {
    cpu: Option<Duration>,
    peak_bytes: Option<u64>,
    raw_status: i32,
    wall: Duration,
    timed_out: bool,
    leaked: bool,
    survivors: bool,
}

pub struct Request<'a> {
    pub argv: &'a [String],
    pub environment: &'a [(String, String)],
    pub cwd: &'a Path,
    pub evidence: &'a Path,
    pub cap: Duration,
    pub grace: Duration,
    pub max_output: usize,
    /// The home the case belongs to. Where a case gets a home of its own, that home nests in
    /// this one.
    pub home: &'a crate::producer::Home,
    /// Asked while the case runs, when given. Once it answers true the case is stopped with its
    /// whole tree, and the run gives an interrupted error, never a result.
    pub stop: Option<&'a dyn Fn() -> bool>,
}

/// A scoped worker may launch cases only while it is part of that verified allocation.
pub fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    #[cfg(unix)]
    return unix::verify_allocation(path);
    #[cfg(windows)]
    return windows::verify_allocation(path);
}

/// Starts the case supervisor in the caller's allocation. A supervisor error provides no verdict.
#[cfg(target_os = "linux")]
pub fn run(request: Request<'_>) -> io::Result<Finished> {
    let started = Instant::now();
    let limits = drain::Limits {
        cap: Some(
            request
                .cap
                .checked_add(request.grace + CLEANUP)
                .ok_or_else(|| io::Error::other("case timeout overflow"))?,
        ),
        grace: Duration::ZERO,
    };
    limits.check().map_err(io::Error::other)?;
    let report = request.evidence.join(REPORT);
    let mut supervisor = supervisor_command(&request, &report)?;
    let mut child = super::owned::launching(|| reaper::spawn(&mut supervisor))?;
    // Child::wait closes its stdin. Keep the parent-lifetime pipe through retirement.
    let _control = child
        .stdin
        .take()
        .expect("the supervisor has a control pipe");
    let pid = child.id();
    let mut watch = request.stop.map(watch);
    let mut observed = drain::capture_observed(
        crate::producer::Producer::from_child(child),
        &limits,
        started,
        ByteBudget::new(request.max_output),
        &mut || unix::cancel(pid),
        watch
            .as_mut()
            .map(|watch| watch as &mut dyn FnMut() -> drain::Observation),
    )
    .map_err(|failure| {
        let _ = super::owned::reap(failure.child.into_child());
        io::Error::other(failure.why)
    })?;
    let Some(mut child) = observed
        .child
        .take()
        .map(crate::producer::Exited::into_child)
    else {
        return Err(io::Error::other(
            "the case supervisor did not supply an owned exit",
        ));
    };
    let status = child.wait()?;
    if observed.termination == drain::Termination::Stopped {
        return Err(stopped());
    }
    if !status.success()
        || observed.abandoned
        || observed.unread.is_some()
        || observed.unseen.is_some()
    {
        let [_, stderr] = observed.take_captured();
        return Err(io::Error::other(format!(
            "the case supervisor did not prove retirement ({status}): {}",
            String::from_utf8_lossy(&stderr)
        )));
    }
    let outcome = read_report(&report)?;
    let [stdout, stderr] = observed.take_captured();
    Ok(Finished {
        exit: unix::exit_code(outcome.raw_status),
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

/// Turns a stop check into what the drain asks while the case runs: nothing changes until the
/// check answers true.
#[cfg(any(target_os = "linux", windows))]
fn watch(stop: &dyn Fn() -> bool) -> impl FnMut() -> super::drain::Observation + '_ {
    use super::drain::Observation;
    move || {
        if stop() {
            Observation::Stop
        } else {
            Observation::Waiting
        }
    }
}

/// A case its caller stopped. It has no verdict, so it can never be read as one.
fn stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "the case was stopped by its caller",
    )
}

#[cfg(unix)]
fn supervisor_command(request: &Request<'_>, report: &Path) -> io::Result<Command> {
    let mut supervisor = Command::new(std::env::current_exe()?);
    supervisor
        .current_dir(request.cwd)
        .arg(HELPER)
        .arg(report)
        .arg(request.cap.as_nanos().to_string())
        .arg(request.grace.as_nanos().to_string())
        .args(request.argv)
        .envs(
            request
                .environment
                .iter()
                .map(|(key, value)| (format!("{NATIVE_CASE_ENV_PREFIX}{key}"), value)),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(supervisor)
}

#[cfg(unix)]
fn read_report(path: &Path) -> io::Result<Outcome> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    const LIMIT: u64 = 128;
    let file = std::fs::File::from(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the case receipt is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    std::fs::remove_file(path)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("the case receipt exceeds its size limit"));
    }
    let [a, b, c, d, e, cpu, rss] = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .filter(|text| !text.contains(['\r', '\n']))
        .map(|text| text.split(' ').collect::<Vec<_>>())
        .and_then(|parts| <[_; 7]>::try_from(parts).ok())
        .ok_or_else(|| io::Error::other("invalid case supervisor report"))?;
    let bad = || io::Error::other("invalid case supervisor report field");
    let bit = |text| match text {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(bad()),
    };
    let quantity = |text: &str| match text {
        "-" => Ok(None),
        value => value.parse::<u64>().map(Some).map_err(|_| bad()),
    };
    Ok(Outcome {
        cpu: quantity(cpu)?.map(Duration::from_nanos),
        peak_bytes: quantity(rss)?,
        raw_status: a.parse().map_err(|_| bad())?,
        wall: Duration::from_nanos(b.parse().map_err(|_| bad())?),
        timed_out: bit(c)?,
        leaked: bit(d)?,
        survivors: bit(e)?,
    })
}

/// The worker itself stays alive until any case descendants have retired.
#[cfg(unix)]
pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != HELPER {
        return None;
    }
    Some(match supervise(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fastgate: case supervision failed: {error}");
            ExitCode::from(125)
        }
    })
}

#[cfg(unix)]
fn supervise(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<()> {
    let report = PathBuf::from(args.next().ok_or(io::ErrorKind::InvalidInput)?);
    let mut duration = || {
        args.next()
            .and_then(|s| s.to_str()?.parse().ok())
            .map(Duration::from_nanos)
            .ok_or(io::ErrorKind::InvalidInput)
    };
    let cap = duration()?;
    let grace = duration()?;
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .envs(std::env::vars_os().filter_map(|(key, value)| {
            key.to_str()?
                .strip_prefix(NATIVE_CASE_ENV_PREFIX)
                .map(|key| (key.to_owned(), value))
        }));
    let outcome = unix::supervise(&mut command, cap, grace)?;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(report)?
        .write_all(
            format!(
                "{} {} {} {} {} {} {}\n",
                outcome.raw_status,
                outcome.wall.as_nanos(),
                u8::from(outcome.timed_out),
                u8::from(outcome.leaked),
                u8::from(outcome.survivors),
                outcome
                    .cpu
                    .map_or("-".into(), |time| time.as_nanos().to_string()),
                outcome
                    .peak_bytes
                    .map_or("-".into(), |bytes| bytes.to_string()),
            )
            .as_bytes(),
        )
}

#[cfg(windows)]
pub fn run(request: Request<'_>) -> io::Result<Finished> {
    windows::run(request)
}

#[cfg(windows)]
pub fn dispatch() -> Option<ExitCode> {
    windows::dispatch()
}

#[cfg(target_os = "macos")]
pub fn run(request: Request<'_>) -> io::Result<Finished> {
    unix::run(request)
}

#[cfg(unix)]
fn unix_usage() -> (Option<Duration>, Option<u64>) {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeValLike;
    let Ok(usage) = getrusage(UsageWho::RUSAGE_CHILDREN) else {
        return (None, None);
    };
    let cpu = usage
        .user_time()
        .num_microseconds()
        .checked_add(usage.system_time().num_microseconds())
        .and_then(|us| u64::try_from(us).ok())
        .map(Duration::from_micros);
    let bytes = u64::try_from(usage.max_rss()).ok().and_then(|rss| {
        if cfg!(target_os = "macos") {
            Some(rss)
        } else {
            rss.checked_mul(1024)
        }
    });
    (cpu, bytes)
}

#[cfg(unix)]
fn parent_present() -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let control = std::io::stdin();
    let mut pipes = [PollFd::new(&control, PollFlags::IN)];
    loop {
        match poll(&mut pipes, Some(&Timespec::default())) {
            Ok(_) => return Ok(pipes[0].revents().is_empty()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Runs one case beside its siblings. On Linux the run's own process groups stay shared while it
/// runs, so no exclusive capture reaps a sibling's tree under it.
pub fn run_beside_siblings(request: Request<'_>) -> Result<Finished, String> {
    #[cfg(target_os = "linux")]
    return crate::isolation::group::tree::with_parallel_children(|| run(request))
        .and_then(|result| result.map_err(|e| e.to_string()));
    #[cfg(not(target_os = "linux"))]
    return run(request).map_err(|why| why.to_string());
}

/// Proves the tree every case of a group shared retired, once every case joined and reaped its
/// own child. Unknown blocks later launches.
pub fn finish_group(grace: Duration) -> (super::Retire, Option<String>) {
    use super::{Retire, owned};
    #[cfg(target_os = "linux")]
    {
        use crate::isolation::group::{retire, tree};
        if owned::children().is_empty() && tree::no_children() == Ok(true) {
            return (Retire::Clean, None);
        }
        let (retired, why) = retire::tree(grace, || {});
        if retired == Retire::Unknown || !owned::children().is_empty() {
            owned::block_launches();
            return (Retire::Unknown, why);
        }
        (retired, why)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = grace;
        if owned::launches_blocked() {
            let why = "a native case did not prove its tree retired".to_owned();
            (Retire::Unknown, Some(why))
        } else {
            (Retire::Clean, None)
        }
    }
}
