//! The trusted child waits for placement before loading the test's environment or program.

use super::case_group::{CaseGroup, RecorderGroup, recording};
use rustix::fd::OwnedFd;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::{ffi::OsStringExt, net::UnixStream, process::CommandExt};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

mod recorded;

const EXEC: &str = "__fastgate-case-exec";
const PREFIX: &[u8] = b"FASTGATE_CASE_ENV_";
const MAX_RECORDER_START: Duration = Duration::from_secs(1);

/// A detached tracing prefix whose child execs the case helper in the original PID.
pub struct CaseTrace {
    argv: Vec<String>,
    group: Option<RecorderGroup>,
}

impl CaseTrace {
    pub fn detached(argv: Vec<String>) -> Self {
        Self { argv, group: None }
    }

    pub(super) fn with_group(mut self, group: RecorderGroup) -> Self {
        self.group = Some(group);
        self
    }
}

/// An inherited descriptor may be part of an ordinary workload and must not be closed for a trace.
pub fn has_closed_case_descriptors() -> bool {
    recorded::verify_closed(None).is_ok()
}

pub(super) fn spawn(
    work: &Command,
    group: &CaseGroup<'_>,
    deadline: Instant,
    trace: Option<CaseTrace>,
) -> io::Result<Child> {
    if let Some(trace) = trace {
        let start_deadline = recorder_start_deadline(Instant::now(), deadline);
        if let Some(held) = recording_start(work, trace, start_deadline)? {
            match release(held, group, start_deadline, deadline) {
                Ok(child) => return Ok(child),
                Err(ReleaseError::MaybeStarted(why)) => return Err(why),
                Err(ReleaseError::Untouched(_)) => {}
            }
        }
    }
    remaining(deadline)?;
    release(hold(work, None)?, group, deadline, deadline).map_err(ReleaseError::into_error)
}

fn recorder_start_deadline(now: Instant, deadline: Instant) -> Instant {
    now + (deadline.saturating_duration_since(now) / 4).min(MAX_RECORDER_START)
}

struct Held {
    gate: UnixStream,
    child: Child,
    pipes: Option<recorded::Pipes>,
}

fn recording_start(
    work: &Command,
    trace: CaseTrace,
    deadline: Instant,
) -> io::Result<Option<Held>> {
    if remaining(deadline).is_err() {
        return Ok(None);
    }
    if let Ok(mut held) = hold(work, Some(trace)) {
        if recorded::wait_for_helper(&mut held.gate, held.child.id(), deadline).is_ok() {
            return Ok(Some(held));
        }
        // The helper cannot exec until release sends its go byte. Retry the untouched case
        // only after reaping this attempt, and within the same deadline.
        super::super::owned::reap(held.child).map_err(io::Error::other)?;
    }
    Ok(None)
}

fn hold(work: &Command, trace: Option<CaseTrace>) -> io::Result<Held> {
    let (controller, gate) = UnixStream::pair()?;
    let fd: OwnedFd = gate.into();
    let (mut helper, pipes) = helper(trace)?;
    helper
        .env_clear()
        .envs(carried(work))
        .arg(EXEC)
        .arg(if pipes.is_some() {
            "recorded"
        } else {
            "ordinary"
        })
        .arg(work.get_program())
        .args(work.get_args())
        .process_group(0)
        .stdin(Stdio::from(fd));
    if let Some(cwd) = work.get_current_dir() {
        helper.current_dir(cwd);
    }
    let child = super::super::reaper::spawn(&mut helper)?;
    // Close the parent's copy of the child's descriptor before awaiting EOF from exec.
    drop(helper);
    Ok(Held {
        gate: controller,
        child,
        pipes,
    })
}

fn helper(trace: Option<CaseTrace>) -> io::Result<(Command, Option<recorded::Pipes>)> {
    let exe = std::env::current_exe()?;
    let Some(trace) = trace else {
        let mut helper = Command::new(exe);
        helper.stdout(Stdio::piped()).stderr(Stdio::piped());
        return Ok((helper, None));
    };
    let (program, args) = trace
        .argv
        .split_first()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut tracer = trace
        .group
        .ok_or(io::ErrorKind::InvalidInput)?
        .command(program)?;
    tracer
        .args(args)
        .arg(exe)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok((tracer, Some(recorded::Pipes::new()?)))
}

enum ReleaseError {
    Untouched(io::Error),
    MaybeStarted(io::Error),
}

impl ReleaseError {
    fn into_error(self) -> io::Error {
        match self {
            Self::Untouched(why) | Self::MaybeStarted(why) => why,
        }
    }
}

fn release(
    mut held: Held,
    group: &CaseGroup<'_>,
    start_deadline: Instant,
    deadline: Instant,
) -> Result<Child, ReleaseError> {
    let result = go(&mut held, group, start_deadline).and_then(|()| {
        confirm_exec(deadline, |timeout, bytes| {
            held.gate.set_read_timeout(Some(timeout))?;
            held.gate.read(bytes)
        })
        .map_err(ReleaseError::MaybeStarted)
    });
    match result {
        Ok(()) => Ok(held.child),
        Err(why) => {
            super::super::owned::reap(held.child)
                .map_err(|error| ReleaseError::MaybeStarted(io::Error::other(error)))?;
            Err(why)
        }
    }
}

fn go(held: &mut Held, group: &CaseGroup<'_>, deadline: Instant) -> Result<(), ReleaseError> {
    group
        .place(held.child.id())
        .map_err(ReleaseError::Untouched)?;
    remaining(deadline).map_err(ReleaseError::Untouched)?;
    if let Some(pipes) = held.pipes.take() {
        pipes.release(&held.gate, &mut held.child, deadline)
    } else {
        held.gate
            .write_all(b"g")
            .map_err(ReleaseError::MaybeStarted)
    }
}

fn confirm_exec(
    deadline: Instant,
    mut read: impl FnMut(Duration, &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut ready = [0];
    let mut read_one = |bytes: &mut [u8]| {
        loop {
            match read(remaining(deadline)?, bytes) {
                Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    };
    if read_one(&mut ready)? != 1 || ready != *b"r" {
        return Err(io::Error::other(
            "the case exec helper did not confirm readiness",
        ));
    }
    if read_one(&mut ready)? != 0 {
        return Err(io::Error::other(
            "the case exec helper could not start the test program",
        ));
    }
    Ok(())
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let time = deadline.saturating_duration_since(Instant::now());
    if time.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the case launch deadline elapsed",
        ));
    }
    Ok(time)
}

// Nextest's commands inherit the environment and then add or remove individual keys.
fn carried(work: &Command) -> impl Iterator<Item = (OsString, OsString)> {
    let mut values: BTreeMap<_, _> = std::env::vars_os().collect();
    for (key, value) in work.get_envs() {
        match value {
            Some(value) => {
                values.insert(key.to_owned(), value.to_owned());
            }
            None => {
                values.remove(key);
            }
        }
    }
    values.into_iter().map(|(key, value)| {
        let mut carrier = PREFIX.to_vec();
        carrier.extend_from_slice(key.as_encoded_bytes());
        (OsString::from_vec(carrier), value)
    })
}

pub fn dispatch_case() -> Option<ExitCode> {
    super::facts::dispatch()
        .or_else(recording::dispatch)
        .or_else(dispatch_placed_case)
}

fn dispatch_placed_case() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != EXEC {
        return None;
    }
    if let Err(why) = exec(args) {
        eprintln!("fastgate: could not exec the placed test case: {why}");
    }
    Some(ExitCode::from(125))
}

fn exec(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let mode = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let fd = rustix::io::fcntl_dupfd_cloexec(io::stdin(), 3)?;
    let mut gate = UnixStream::from(fd);
    let pipes = match mode.as_encoded_bytes() {
        b"recorded" => Some(recorded::placed_outputs(&mut gate)?),
        b"ordinary" => {
            let mut go = [0];
            gate.read_exact(&mut go)?;
            if go != *b"g" {
                return Err(io::ErrorKind::InvalidData.into());
            }
            None
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    let restored = std::env::vars_os().filter_map(|(key, value)| {
        key.as_encoded_bytes()
            .strip_prefix(PREFIX)
            .map(|key| (OsString::from_vec(key.to_vec()), value))
    });
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(restored)
        .args(args)
        .stdin(Stdio::null());
    if let Some((stdout, stderr)) = pipes {
        command
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
    }
    gate.write_all(b"r")?;
    let failure = command.exec();
    let _ = gate.write_all(b"e");
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    /// Disconnects a socket end however many descriptors still name it. Another test's fork
    /// copies every descriptor this process holds until its exec closes the copy, so dropping
    /// this one does not close the socket.
    fn disconnect(end: UnixStream) {
        end.shutdown(Shutdown::Both).unwrap();
    }

    #[test]
    fn case_exec_reads_retry_interruptions_without_resetting_the_deadline() {
        let (mut control, child) = UnixStream::pair().unwrap();
        (&child).write_all(b"r").unwrap();
        // The end of the stream stands for the CLOEXEC descriptor closing at the exec.
        disconnect(child);
        let mut calls = 0;
        let mut last_timeout = Duration::from_secs(1);
        confirm_exec(Instant::now() + last_timeout, |timeout, bytes| {
            assert!(timeout <= last_timeout);
            last_timeout = timeout;
            calls += 1;
            // The socket's timed reads are interruptible at both handshakes, for
            // example when a parallel case delivers SIGCHLD.
            if matches!(calls, 1 | 3) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            control.set_read_timeout(Some(timeout))?;
            control.read(bytes)
        })
        .unwrap();
        assert_eq!(calls, 4);
    }

    #[test]
    fn recording_start_reserves_the_case_window() {
        let now = Instant::now();
        assert_eq!(
            recorder_start_deadline(now, now + Duration::from_millis(200)),
            now + Duration::from_millis(50),
        );
        assert_eq!(
            recorder_start_deadline(now, now + Duration::from_secs(20)),
            now + MAX_RECORDER_START
        );
    }

    #[test]
    fn a_disconnected_recording_helper_has_received_no_go_byte() {
        let (gate, helper) = UnixStream::pair().unwrap();
        // The copy a concurrent fork can hold, kept for the whole release.
        let forked_copy = helper.try_clone().unwrap();
        disconnect(helper);
        // A fallback capture elsewhere in the process may reap or kill any child it does not
        // own, so the placeholder lives under the shared child lease.
        let (status, release) = crate::process::tree::with_parallel_children(|| {
            let mut placeholder = Command::new("/bin/true").spawn().unwrap();
            let release = recorded::Pipes::new().unwrap().release(
                &gate,
                &mut placeholder,
                Instant::now() + Duration::from_secs(1),
            );
            (placeholder.wait().unwrap(), release)
        })
        .unwrap();
        drop(forked_copy);
        assert!(status.success());
        assert!(matches!(release, Err(ReleaseError::Untouched(_))));
    }
}
