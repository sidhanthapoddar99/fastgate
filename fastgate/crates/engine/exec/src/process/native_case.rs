//! One native case inside an already verified workload allocation.

#[cfg(target_os = "macos")]
mod pipes;
#[cfg(target_os = "linux")]
mod pooled;
#[cfg(unix)]
mod report;
#[cfg(target_os = "linux")]
mod serve;
#[cfg(target_os = "linux")]
mod unix;
#[cfg(target_os = "macos")]
#[path = "native_case/macos.rs"]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod wire;

#[cfg(target_os = "linux")]
use super::{capture::ByteBudget, drain};
#[cfg(unix)]
mod transport;
use super::left::{Left, Waiting};
use crate::producer::Settled;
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
use transport::supervisor_command;

#[cfg(unix)]
const HELPER: &str = "__fastgate-native-case";
/// The long-lived supervisor that runs one case after another.
#[cfg(target_os = "linux")]
const WORKER: &str = "__fastgate-native-cases";
/// Becomes a target's wrap, which then starts [`WORKER`].
#[cfg(target_os = "linux")]
const WRAP: &str = "__fastgate-native-wrap";
#[cfg(unix)]
const REPORT: &str = "process-outcome";
#[cfg(unix)]
const CLEANUP: Duration = Duration::from_secs(6);

pub struct Finished {
    pub exit: Option<i32>,
    /// The signal that ended the case, by number. Windows has none.
    pub signal: Option<i32>,
    pub wall: Duration,
    pub timed_out: bool,
    /// Something else than its time cap killed it, such as the system when its memory ran out.
    pub killed: bool,
    pub leaked: bool,
    /// What it left running, when the run waited for that long enough to say so.
    pub left: Option<Left>,
    pub survivors: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub cpu: Option<Duration>,
    pub peak_bytes: Option<u64>,
}

#[cfg(unix)]
use report::Outcome;

pub struct Request<'a> {
    pub argv: &'a [String],
    /// How many of the first words of `argv` are a wrap that may start a pooled supervisor in the
    /// case's place, once for all cases with the same environment and folder.
    pub wrap: usize,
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
    /// Run on a long-lived supervisor that runs one case after another, where the platform has
    /// one, instead of a supervisor started for this case alone. Such a supervisor lives until
    /// [`finish_group`], so only a pool of cases that ends with it may ask for one.
    pub pooled: bool,
    /// Start the case with only `environment` and nothing inherited from the supervisor.
    pub isolated: bool,
    /// Inherited environment variables removed before applying `environment`.
    pub removed: &'a [&'a str],
}

/// A scoped worker may launch cases only while it is part of that verified allocation.
pub fn verify_allocation(path: Option<&Path>) -> io::Result<()> {
    #[cfg(unix)]
    return unix::verify_allocation(path);
    #[cfg(windows)]
    return windows::verify_allocation(path);
}

/// Runs the case under a supervisor in the caller's allocation. A supervisor error provides no
/// verdict. Apart from that, whether every process the case started is shown gone: its supervisor's
/// own answer shows it, after which that supervisor has no child left, or that it never came to
/// start the case.
#[cfg(target_os = "linux")]
pub fn run(request: Request<'_>) -> (io::Result<Finished>, bool) {
    if request.pooled {
        pooled::run(request)
    } else {
        run_alone(request)
    }
}

/// Starts a case supervisor for this case alone.
#[cfg(target_os = "linux")]
fn run_alone(request: Request<'_>) -> (io::Result<Finished>, bool) {
    let report = request.evidence.join(REPORT);
    let limits = drain::Limits {
        cap: request.cap.checked_add(request.grace + CLEANUP),
        grace: Duration::ZERO,
    };
    let started = limits
        .cap
        .ok_or_else(|| "case timeout overflow".to_owned())
        .and_then(|_| limits.check())
        .map_err(io::Error::other)
        .and_then(|()| start_alone(&request, &report));
    let child = match started {
        Ok(child) => child,
        // Nothing was started.
        Err(why) => return (Err(why), true),
    };
    settle_alone(child, &report, &limits, (request.stop, request.max_output))
}

/// Waits for the supervisor of one case, and judges the case and its retirement by the receipt it
/// left at `report`.
#[cfg(target_os = "linux")]
fn settle_alone(
    child: std::process::Child,
    report: &Path,
    limits: &drain::Limits,
    watched: (Option<&dyn Fn() -> bool>, usize),
) -> (io::Result<Finished>, bool) {
    let (drained, ended) = drain_alone(child, limits, watched);
    // Read once the supervisor is reaped, so it can add nothing after.
    let receipt = ended.and_then(|_| report::receipt(report).ok());
    let retired = receipt.is_some() || ended.is_some_and(never_began);
    let finished = match (drained, receipt) {
        (Ok([stdout, stderr]), Some(report::Receipt::Outcome(outcome))) => {
            Ok(finished(outcome, stdout, stderr))
        }
        (Ok(_), _) => Err(io::Error::other(
            "the case supervisor ended without its receipt",
        )),
        (Err(why), _) => Err(why),
    };
    (finished, retired)
}

/// Whether the supervisor that ended so started nothing. It catches SIGTERM before it starts the
/// case, so one that SIGTERM ended had not come so far.
#[cfg(target_os = "linux")]
fn never_began(ended: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    ended.signal() == Some(nix::sys::signal::Signal::SIGTERM as i32)
}

#[cfg(target_os = "linux")]
fn start_alone(request: &Request<'_>, report: &Path) -> io::Result<std::process::Child> {
    let mut supervisor = supervisor_command(request, report)?;
    fastgate_base::trace::record_child_process();
    super::owned::launching(|| reaper::spawn(&mut supervisor))
}

/// Drains the supervisor's output and reaps it: its captured stdout and stderr once it ended well,
/// and apart from that how it ended, once it is reaped.
#[cfg(target_os = "linux")]
fn drain_alone(
    mut child: std::process::Child,
    limits: &drain::Limits,
    (stop, max_output): (Option<&dyn Fn() -> bool>, usize),
) -> (io::Result<[Vec<u8>; 2]>, Option<std::process::ExitStatus>) {
    let started = Instant::now();
    // Child::wait closes its stdin. Keep the parent-lifetime pipe through retirement.
    let _control = child
        .stdin
        .take()
        .expect("the supervisor has a control pipe");
    let pid = child.id();
    let mut watch = stop.map(watch);
    let observed = drain::capture(
        crate::producer::Producer::from_child(child),
        limits,
        started,
        ByteBudget::new(max_output),
        &mut || unix::cancel(pid),
        watch
            .as_mut()
            .map(|watch| watch as &mut dyn FnMut() -> drain::Observation),
    );
    let mut observed = match observed {
        Ok(observed) => observed,
        Err(failure) => {
            let ended = super::owned::reap_status(failure.child.into_child()).ok();
            return (Err(io::Error::other(failure.why)), ended);
        }
    };
    let Some(mut child) = observed
        .child
        .take()
        .map(crate::producer::Exited::into_child)
    else {
        let why = "the case supervisor did not supply an owned exit";
        return (Err(io::Error::other(why)), None);
    };
    let status = match child.wait() {
        Ok(status) => status,
        Err(why) => return (Err(why), None),
    };
    if observed.termination == drain::Termination::Stopped {
        return (Err(stopped()), Some(status));
    }
    if !status.success()
        || observed.abandoned
        || observed.unread.is_some()
        || observed.unseen.is_some()
    {
        let [_, stderr] = observed.take_captured();
        return (Err(supervisor_failed(status, &stderr)), Some(status));
    }
    (Ok(observed.take_captured()), Some(status))
}

#[cfg(unix)]
fn finished(outcome: Outcome, stdout: Vec<u8>, stderr: Vec<u8>) -> Finished {
    use std::os::unix::process::ExitStatusExt;
    let status = std::process::ExitStatus::from_raw(outcome.raw_status);
    let killed = status.signal() == Some(nix::sys::signal::Signal::SIGKILL as i32);
    Finished {
        exit: status.code(),
        signal: status.signal(),
        killed: killed && !outcome.timed_out,
        wall: outcome.wall,
        timed_out: outcome.timed_out,
        leaked: outcome.leaked,
        left: outcome.left,
        survivors: outcome.survivors,
        stdout,
        stderr,
        cpu: outcome.cpu,
        peak_bytes: outcome.peak_bytes,
    }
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

/// The most of a failed supervisor's reason a failure keeps, in bytes.
#[cfg(unix)]
const REASON_LIMIT: usize = 400;

/// What the supervisor writes on its standard error, after its case's own output, when it gives
/// the case up.
#[cfg(unix)]
const SUPERVISION_FAILED: &str = "fastgate: case supervision failed: ";

/// A case supervisor that ended without its case's outcome: its exit status, then its reason. The
/// reason is the supervisor's own line on its standard error, else the last line written there,
/// cleaned of control characters and cut to [`REASON_LIMIT`] bytes, because that standard error
/// also holds the case's whole output. The run's redactor masks secrets in it before it is shown.
#[cfg(unix)]
fn supervisor_failed(status: impl std::fmt::Display, stderr: &[u8]) -> io::Error {
    let text = String::from_utf8_lossy(stderr);
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    // The case may leave its last line unfinished, so the supervisor's line can follow it.
    let own = text
        .lines()
        .filter_map(|line| line.rfind(SUPERVISION_FAILED).map(|at| &line[at..]))
        .next_back();
    let mut reason = String::new();
    if let Some(line) = own.or_else(|| lines.next_back()) {
        fastgate_base::plain::line(line, &mut reason);
    }
    let reason = reason.trim();
    let why = format!("the case supervisor did not prove retirement ({status})");
    if reason.is_empty() {
        return io::Error::other(why);
    }
    let mut end = reason.len().min(REASON_LIMIT);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let more = if end < reason.len() { "…" } else { "" };
    io::Error::other(format!("{why}: {}{more}", &reason[..end]))
}

/// A case its caller stopped. It has no verdict, so it can never be read as one.
fn stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "the case was stopped by its caller",
    )
}

/// The worker itself stays alive until any case descendants have retired.
#[cfg(unix)]
pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let helper = args.next()?;
    #[cfg(target_os = "linux")]
    if helper == WRAP {
        eprintln!("{SUPERVISION_FAILED}{}", pooled::wrapped::enter(args));
        return Some(ExitCode::from(125));
    }
    #[cfg(target_os = "linux")]
    if helper == WORKER {
        let name = args.next().and_then(|name| name.into_string().ok());
        return Some(match serve::serve(name.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{SUPERVISION_FAILED}{error}");
                ExitCode::from(125)
            }
        });
    }
    if helper != HELPER {
        return None;
    }
    Some(match supervise(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{SUPERVISION_FAILED}{error}");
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
    let isolated = match args.next().and_then(|s| s.into_string().ok()).as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    transport::receive(&mut command, isolated);
    #[cfg(target_os = "linux")]
    return unix::supervise_into(&report, &mut command, (cap, grace));
    #[cfg(target_os = "macos")]
    {
        let outcome = unix::supervise(&mut command, cap, grace)?;
        report::write(&report, &outcome)
    }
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

#[cfg(target_os = "macos")]
fn parent_present() -> io::Result<bool> {
    parent_present_on(std::os::fd::AsFd::as_fd(&std::io::stdin()))
}

/// Whether the parent's end of the control channel is still open and quiet: the parent sends
/// nothing while a case runs, so anything readable there, its end closing included, is a stop.
#[cfg(unix)]
fn parent_present_on(control: std::os::fd::BorrowedFd<'_>) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut pipes = [PollFd::new(&control, PollFlags::IN)];
    loop {
        match poll(&mut pipes, Some(&Timespec::default())) {
            Ok(_) => return Ok(pipes[0].revents().is_empty()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// How a case ended and, apart from that, whether every process it started is shown gone. A case
/// that failed may have retired, and one that passed may not have.
pub struct Ran {
    pub finished: Result<Finished, String>,
    pub retired: bool,
}

/// Runs one case beside its siblings. On Linux the run's own process groups stay shared while it
/// runs, so no exclusive capture reaps a sibling's tree under it. A case not shown gone blocks
/// every later launch of this process, and a blocked launch means it is not shown gone, wherever
/// it was blocked.
pub fn run_beside_siblings(request: Request<'_>) -> Ran {
    #[cfg(target_os = "linux")]
    let (finished, retired) =
        match crate::isolation::group::tree::with_parallel_children(|| run(request)) {
            Ok((finished, retired)) => (finished.map_err(|e| e.to_string()), retired),
            // Before the case started.
            Err(why) => (Err(why), true),
        };
    #[cfg(not(target_os = "linux"))]
    let (finished, retired) = (run(request).map_err(|why| why.to_string()), true);
    if !retired {
        super::owned::block_launches();
    }
    Ran {
        finished,
        retired: !super::owned::launches_blocked(),
    }
}

/// Ends this process's case supervisors that hold no case: each exits on its own and is reaped,
/// or is killed and reaped after the cleanup time. Run before any proof that the whole process
/// tree retired, which an idle supervisor would otherwise fail. A supervisor that cannot be shown
/// gone blocks later launches.
pub fn retire_idle() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Err(why) = pooled::close_idle() {
        super::owned::block_launches();
        return Err(why);
    }
    Ok(())
}

/// Proves the tree every case of a group shared retired, once every case joined and reaped its
/// own child. Unknown blocks later launches.
pub fn finish_group(grace: Duration) -> Settled {
    finish(grace, false)
}

/// Allow explicitly retained services until their serial owner closes.
pub fn finish_borrowers(grace: Duration) -> Settled {
    finish(grace, true)
}

fn finish(grace: Duration, borrowing: bool) -> Settled {
    use super::{Retire, owned};
    let settled = |retire, fault: Option<String>| Settled {
        retire,
        faults: fault.into_iter().collect(),
        reaped: retire != Retire::Unknown,
        left: None,
    };
    #[cfg(target_os = "linux")]
    {
        use crate::isolation::group::{retire, tree, tree::pids};
        if let Err(why) = retire_idle() {
            return settled(Retire::Unknown, Some(why));
        }
        if borrowing && let Some(clean) = super::capture::only_servers() {
            return if clean {
                settled(Retire::Clean, None)
            } else {
                owned::block_launches();
                let why = "cannot verify children alongside retained servers";
                settled(Retire::Unknown, Some(why.into()))
            };
        }
        if owned::children().is_empty() && tree::no_children() == Ok(true) {
            return settled(Retire::Clean, None);
        }
        let mut waiting = Waiting::new(grace);
        let (mut retired, why) = retire::tree(grace, || {}, |live| waiting.look(|| pids(live)));
        if retired == Retire::Unknown || !owned::children().is_empty() {
            owned::block_launches();
            retired = Retire::Unknown;
        }
        Settled {
            left: waiting.over(retired),
            ..settled(retired, why)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (grace, borrowing);
        if owned::launches_blocked() {
            let why = "a native case did not prove its tree retired".to_owned();
            settled(Retire::Unknown, Some(why))
        } else {
            settled(Retire::Clean, None)
        }
    }
}

#[cfg(all(test, unix))]
mod failure_tests {
    use super::{REASON_LIMIT, SUPERVISION_FAILED, supervisor_failed};

    /// `script` stands in for a supervisor that is stopped as soon as it runs. Whether its case is
    /// shown gone.
    #[cfg(target_os = "linux")]
    fn retired_when_stopped(script: &str) -> bool {
        use std::{cell::Cell, process::Stdio, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script]).env("READY", &ready);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let child = fastgate_base::reaper::spawn(command.stderr(Stdio::piped())).unwrap();
        let limits = super::drain::Limits {
            cap: Some(Duration::from_secs(20)),
            grace: Duration::ZERO,
        };
        let asked = Cell::new(false);
        let stop = || {
            asked.set(asked.get() || ready.exists());
            asked.get()
        };
        let report = dir.path().join("report");
        let (finished, retired) =
            super::settle_alone(child, &report, &limits, (Some(&stop), 1 << 10));
        assert!(asked.get(), "the stop came before the end");
        let why = finished.err().expect("a stopped case has no verdict");
        assert_eq!(why.kind(), std::io::ErrorKind::Interrupted, "{why}");
        retired
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_supervisor_stopped_before_it_caught_the_stop_started_no_case() {
        // Ended by the stop itself, so it had not begun.
        assert!(retired_when_stopped(": > \"$READY\"; exec sleep 20"));
        // It caught the stop, so it may have started its case, and it left no receipt.
        assert!(!retired_when_stopped(
            "trap 'exit 125' TERM; : > \"$READY\"; while :; do sleep 0.05; done"
        ));
    }

    #[test]
    fn a_failed_supervisor_names_its_own_line_cleaned_and_cut() {
        let noise = "case output\n".repeat(1000);
        let own = format!("{SUPERVISION_FAILED}the \u{1b}[31mgroup\u{1b}[0m could not start\n");
        let stderr = format!("{noise}unfinished{own}late\n");
        let why = supervisor_failed("exit status: 125", stderr.as_bytes());
        assert_eq!(
            why.to_string(),
            "the case supervisor did not prove retirement (exit status: 125): \
             fastgate: case supervision failed: the group could not start"
        );

        let long = format!("{SUPERVISION_FAILED}{}\n", "é".repeat(REASON_LIMIT));
        let why = supervisor_failed("exit status: 125", long.as_bytes()).to_string();
        assert!(
            why.ends_with('…') && why.len() < REASON_LIMIT + 100,
            "{why}"
        );

        let why = supervisor_failed("signal: 9 (SIGKILL)", b"first\nlast words\n\n");
        assert!(
            why.to_string()
                .ends_with("(signal: 9 (SIGKILL)): last words")
        );
        let why = supervisor_failed("exit status: 1", b"");
        assert_eq!(
            why.to_string(),
            "the case supervisor did not prove retirement (exit status: 1)"
        );
    }
}
