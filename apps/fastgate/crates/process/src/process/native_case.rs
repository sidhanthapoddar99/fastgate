//! One native case inside an already verified workload allocation.

mod unix;

use super::{capture::ByteBudget, drain, reaper};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const HELPER: &str = "__fastgate-native-case";
const REPORT: &str = "process-outcome";
const CLEANUP: Duration = Duration::from_secs(6);
const CARRIED: &str = "FASTGATE_NATIVE_CASE_ENV_";

pub struct Finished {
    pub exit: Option<i32>,
    pub wall: Duration,
    pub timed_out: bool,
    pub leaked: bool,
    pub survivors: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Outcome {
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
}

/// A scoped worker may launch cases only while it is part of that verified allocation.
pub fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    unix::verify_allocation(path)
}

/// Starts the case supervisor in the caller's allocation. A supervisor error provides no verdict.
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
    let mut supervisor = Command::new(std::env::current_exe()?);
    supervisor
        .current_dir(request.cwd)
        .arg(HELPER)
        .arg(&report)
        .arg(request.cap.as_nanos().to_string())
        .arg(request.grace.as_nanos().to_string())
        .args(request.argv)
        .envs(
            request
                .environment
                .iter()
                .map(|(key, value)| (format!("{CARRIED}{key}"), value)),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = super::owned::launching(|| reaper::spawn(&mut supervisor))?;
    let pid = child.id();
    let mut observed = drain::capture(
        child,
        &limits,
        started,
        ByteBudget::new(request.max_output),
        &mut || unix::cancel(pid),
    )
    .map_err(|failure| {
        let _ = super::owned::reap(failure.child);
        io::Error::other(failure.why)
    })?;
    let Some(mut child) = observed.child.take() else {
        return Err(io::Error::other(
            "the case supervisor did not supply an owned exit",
        ));
    };
    let status = child.wait()?;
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
    })
}

fn read_report(path: &Path) -> io::Result<Outcome> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(64)
        .read_to_end(&mut bytes)?;
    std::fs::remove_file(path)?;
    let [a, b, c, d, e] = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.lines().next())
        .map(|text| text.split(' ').collect::<Vec<_>>())
        .and_then(|parts| <[_; 5]>::try_from(parts).ok())
        .ok_or_else(|| io::Error::other("invalid case supervisor report"))?;
    let bad = || io::Error::other("invalid case supervisor report field");
    let bit = |text| match text {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(bad()),
    };
    Ok(Outcome {
        raw_status: a.parse().map_err(|_| bad())?,
        wall: Duration::from_nanos(b.parse().map_err(|_| bad())?),
        timed_out: bit(c)?,
        leaked: bit(d)?,
        survivors: bit(e)?,
    })
}

/// The worker itself stays alive until any case descendants have retired.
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
                .strip_prefix(CARRIED)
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
                "{} {} {} {} {}\n",
                outcome.raw_status,
                outcome.wall.as_nanos(),
                u8::from(outcome.timed_out),
                u8::from(outcome.leaked),
                u8::from(outcome.survivors),
            )
            .as_bytes(),
        )
}
