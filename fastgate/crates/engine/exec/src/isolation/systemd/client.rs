//! A user-manager client has one process and output deadline.

pub use crate::isolation::outcome::RunError;
use crate::process::placing::{self, PLACEMENT, nap};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[cfg(test)]
pub(crate) mod fixture;

const MAX_OUTPUT: usize = 16 * 1024;

/// What a manager operation that has no enclosing run deadline gets once this process was asked to
/// end. Before, it gets [`PLACEMENT`].
const AT_STOP: Duration = Duration::from_secs(90);

/// The bounded output stream a user-manager call needs.
#[derive(Clone, Copy)]
pub enum Capture {
    None,
    Stdout,
    Stderr,
}

pub fn run(
    cmd: &mut Command,
    capture: Capture,
    timeout: Duration,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    run_until(cmd, capture, deadline_after(timeout)?)
}

pub fn deadline_after(budget: Duration) -> io::Result<Instant> {
    Instant::now()
        .checked_add(budget)
        .ok_or_else(|| io::Error::other("systemd client time limit is too large"))
}

pub fn default_deadline() -> Instant {
    let asked = fastgate_base::stop::asked();
    Instant::now() + if asked { AT_STOP } else { PLACEMENT }
}

/// A client has its own time limit for a call. Give it the same budget as the process supervisor.
fn bus_timeout(end: Instant) -> String {
    let nanos = end.saturating_duration_since(Instant::now()).as_nanos();
    // A zero timeout selects systemd's default. Round up for the native client, while the
    // supervisor still enforces the exact monotonic deadline.
    format!("{}us", nanos.div_ceil(1_000).max(1))
}

pub fn run_until(
    cmd: &mut Command,
    capture: Capture,
    end: Instant,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    if end <= Instant::now() {
        return Err(elapsed());
    }
    let mut command = std::mem::replace(cmd, Command::new("/bin/false"));
    command
        .env("SYSTEMD_BUS_TIMEOUT", bus_timeout(end))
        .stdout(if matches!(capture, Capture::Stdout) {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if matches!(capture, Capture::Stderr) {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let child = spawn(command, end)?;
    collect_until(child, capture, end)
}

fn collect_until(
    mut child: Child,
    capture: Capture,
    end: Instant,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let result = collect(&mut child, capture, end);
    if result.is_err() {
        stop(child);
    }
    result
}

/// Keep the diagnostics of a busctl child on its default stderr format for reply matching.
pub fn plain_busctl_stderr(cmd: &mut Command) {
    cmd.env("LC_ALL", "C").env("SYSTEMD_COLORS", "0");
    for name in [
        "SYSTEMD_LOG_LEVEL",
        "SYSTEMD_LOG_TARGET",
        "SYSTEMD_LOG_LOCATION",
        "SYSTEMD_LOG_TIME",
        "SYSTEMD_LOG_TID",
        "SYSTEMD_LOG_COLOR",
        "SYSTEMD_LOG_RATELIMIT_KMSG",
        "SYSTEMD_EXEC_PID",
        "DEBUG_INVOCATION",
    ] {
        cmd.env_remove(name);
    }
}

/// The unit named by systemd's refusal of a manual start or stop.
pub fn manual_job_refusal(message: &str) -> Option<&str> {
    message
        .strip_prefix("Operation refused, unit ")?
        .strip_suffix(
            " may be requested by dependency only (it is configured to refuse manual start/stop).",
        )
}

fn collect(child: &mut Child, capture: Capture, end: Instant) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut pipe = match capture {
        Capture::None => None,
        Capture::Stdout => child.stdout.take().map(std::os::fd::OwnedFd::from),
        Capture::Stderr => child.stderr.take().map(std::os::fd::OwnedFd::from),
    }
    .map(std::fs::File::from);
    if let Some(pipe) = &pipe {
        let flags = rustix::fs::fcntl_getfl(pipe)?;
        rustix::fs::fcntl_setfl(pipe, flags | rustix::fs::OFlags::NONBLOCK)?;
    }
    let pid = Pid::from_raw(child.id() as i32)
        .ok_or_else(|| io::Error::other("invalid systemd client PID"))?;
    let exited = pidfd_open(pid, PidfdFlags::empty())?;
    let mut buf = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let now = Instant::now();
        if now >= end {
            return Err(elapsed());
        }
        if let Some(stdout) = pipe.as_mut() {
            match stdout.read(&mut chunk) {
                Ok(0) => pipe = None,
                Ok(n) if n + buf.len() <= MAX_OUTPUT => {
                    buf.extend_from_slice(&chunk[..n]);
                    continue;
                }
                Ok(_) => return Err(io::Error::other("systemd client output exceeded its limit")),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        if pipe.is_none()
            && let Some(status) = child.try_wait()?
        {
            return Ok((status, buf));
        }
        let ready = pipe.as_ref().map_or_else(
            || PollFd::new(&exited, PollFlags::IN),
            |fd| PollFd::new(fd, PollFlags::IN),
        );
        let remaining = end.saturating_duration_since(Instant::now());
        let remaining = nap(remaining).ok_or_else(given_up)?;
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as i64,
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        match poll(&mut [ready], Some(&timeout)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => (),
            Err(why) => return Err(why.into()),
        }
    }
}

pub(crate) fn elapsed() -> io::Error {
    let why = format!("systemd did not answer{}", placing::waited());
    io::Error::new(io::ErrorKind::TimedOut, why)
}

pub(crate) fn given_up() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the run was asked to end")
}

pub fn spawn(cmd: Command, deadline: Instant) -> io::Result<Child> {
    spawn_if(cmd, deadline, || true)
}

/// Check permission on the bounded spawn worker just before invoking the operating system.
pub fn spawn_if(
    mut cmd: Command,
    deadline: Instant,
    permitted: impl FnOnce() -> bool + Send + 'static,
) -> io::Result<Child> {
    spawn_with(
        deadline,
        |work| {
            std::thread::Builder::new()
                .name("fastgate-spawn".into())
                .spawn(work)
                .map(drop)
        },
        move || {
            fastgate_base::reaper::spawn_with(|| {
                if Instant::now() >= deadline {
                    return Err(elapsed());
                }
                if !permitted() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                fastgate_base::trace::observe_command(&cmd);
                cmd.spawn()
            })
        },
    )
}

fn spawn_with(
    deadline: Instant,
    dispatch: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
    launch: impl FnOnce() -> io::Result<Child> + Send + 'static,
) -> io::Result<Child> {
    if Instant::now() >= deadline {
        return Err(elapsed());
    }
    let (send, recv) = std::sync::mpsc::sync_channel(0);
    let permission = Arc::new(AtomicBool::new(true));
    let worker_permission = Arc::clone(&permission);
    dispatch(Box::new(move || {
        let child = if worker_permission.swap(false, Ordering::AcqRel) && Instant::now() < deadline
        {
            launch()
        } else {
            Err(elapsed())
        };
        if let Err(std::sync::mpsc::SendError(Ok(child))) = send.send(child) {
            stop(child);
        }
    }))?;
    let child = match recv.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result?,
        Err(_) => {
            // A worker that had not taken permission yet can no longer spawn the client.
            permission.store(false, Ordering::Release);
            return Err(elapsed());
        }
    };
    if Instant::now() >= deadline {
        stop(child);
        return Err(elapsed());
    }
    Ok(child)
}

/// Signals a directly spawned child while its owner still holds it unreaped.
pub fn signal_child(child: &Child, signal: rustix::process::Signal) -> io::Result<()> {
    signal_unreaped(rustix::process::Pid::from_child(child), signal)
}

pub(crate) fn signal_unreaped(
    pid: rustix::process::Pid,
    signal: rustix::process::Signal,
) -> io::Result<()> {
    use rustix::io::Errno;
    use rustix::process::{PidfdFlags, pidfd_open, pidfd_send_signal};

    match pidfd_open(pid, PidfdFlags::empty()).and_then(|fd| pidfd_send_signal(fd, signal)) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn stop(mut child: Child) {
    let _ = signal_child(&child, rustix::process::Signal::KILL);
    let _ = std::thread::Builder::new().spawn(move || child.wait());
}

pub fn property<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    output.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key == name).then_some(value)
    })
}

pub fn valid_invocation(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && id.bytes().any(|b| b != b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busctl_reply_uses_plain_stderr_without_changing_its_manager_runtime() {
        let dirty = [
            "SYSTEMD_LOG_LEVEL",
            "SYSTEMD_LOG_TARGET",
            "SYSTEMD_LOG_LOCATION",
            "SYSTEMD_LOG_TIME",
            "SYSTEMD_LOG_TID",
            "SYSTEMD_LOG_COLOR",
            "SYSTEMD_LOG_RATELIMIT_KMSG",
            "SYSTEMD_EXEC_PID",
            "DEBUG_INVOCATION",
        ];
        let mut command = Command::new("busctl");
        command
            .envs(dirty.map(|name| (name, "inherited")))
            .env("LC_ALL", "C.UTF-8")
            .env("SYSTEMD_COLORS", "1")
            .env("XDG_RUNTIME_DIR", "/manager-runtime");

        plain_busctl_stderr(&mut command);

        let value = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .expect("entry in the child command")
                .1
        };
        for name in dirty {
            assert_eq!(value(name), None, "{name}");
        }
        assert_eq!(value("LC_ALL"), Some(std::ffi::OsStr::new("C")));
        assert_eq!(value("SYSTEMD_COLORS"), Some(std::ffi::OsStr::new("0")));
        assert_eq!(
            value("XDG_RUNTIME_DIR"),
            Some(std::ffi::OsStr::new("/manager-runtime"))
        );
    }

    #[test]
    fn a_client_with_open_output_cannot_hold_the_join() {
        let (child, holder) = fixture::pipe_holding_client();
        let result = collect_until(
            child,
            Capture::Stdout,
            deadline_after(Duration::from_millis(100)).unwrap(),
        );
        holder.release();
        let d = result.expect_err("open stdout");
        assert_eq!(d.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn an_unresponsive_systemd_client_has_a_deadline() {
        let start = Instant::now();
        let budget = Duration::from_millis(15);
        let error = run(Command::new("sleep").arg("60"), Capture::None, budget)
            .expect_err("the client outlives its budget");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "it waited for the client"
        );
    }

    #[test]
    fn manager_clients_use_the_remaining_budget_and_never_start_after_expiry() {
        let end = Instant::now() + Duration::from_secs(30);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf '%s' \"$SYSTEMD_BUS_TIMEOUT\""])
            .env("SYSTEMD_BUS_TIMEOUT", "5s");
        let (status, timeout) = run_until(&mut cmd, Capture::Stdout, end).expect("probe runs");
        assert!(status.success());
        let timeout = String::from_utf8(timeout).expect("timeout");
        let micros: u64 = timeout
            .trim_end_matches("us")
            .parse()
            .expect("microseconds");
        assert!((5_000_000..=30_000_000).contains(&micros), "{micros}");

        let mut impossible = Command::new("/no-such-systemd-client");
        let error = run_until(&mut impossible, Capture::None, Instant::now())
            .expect_err("expired calls are never spawned");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_delayed_spawn_worker_never_invokes_the_client_after_the_deadline() {
        let (release, wait) = std::sync::mpsc::channel();
        let mut worker = None;
        let error = spawn_with(
            Instant::now() + Duration::from_millis(50),
            |launch| {
                worker = Some(std::thread::spawn(move || {
                    wait.recv().expect("caller returned");
                    launch();
                }));
                Ok(())
            },
            || panic!("the expired manager client was invoked"),
        )
        .expect_err("the caller times out before the worker is released");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        release.send(()).expect("resume the delayed worker");
        worker
            .expect("worker dispatched")
            .join()
            .expect("no invocation");
    }
}
