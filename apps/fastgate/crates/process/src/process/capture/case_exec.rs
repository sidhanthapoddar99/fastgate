//! The trusted child waits for placement before loading the test's environment or program.

use super::case_group::CaseGroup;
use rustix::fd::OwnedFd;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::{ffi::OsStringExt, net::UnixStream, process::CommandExt};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const EXEC: &str = "__fastgate-case-exec";
const PREFIX: &[u8] = b"FASTGATE_CASE_ENV_";

pub(super) fn spawn(work: &Command, group: &CaseGroup<'_>, deadline: Instant) -> io::Result<Child> {
    let (mut controller, gate) = UnixStream::pair()?;
    let fd: OwnedFd = gate.into();
    let mut helper = Command::new(std::env::current_exe()?);
    helper
        .env_clear()
        .envs(carried(work))
        .arg(EXEC)
        .arg(work.get_program())
        .args(work.get_args())
        .process_group(0)
        .stdin(Stdio::from(fd))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = work.get_current_dir() {
        helper.current_dir(cwd);
    }
    let mut child = super::super::reaper::spawn(&mut helper)?;
    // Close the parent's copy of the child's descriptor before awaiting EOF from exec.
    drop(helper);
    match release(&mut controller, group, child.id(), deadline) {
        Ok(()) => Ok(child),
        Err(why) => {
            let _ = child.kill();
            let _ = super::super::owned::reap(child);
            Err(why)
        }
    }
}

fn release(
    gate: &mut UnixStream,
    group: &CaseGroup<'_>,
    pid: u32,
    deadline: Instant,
) -> io::Result<()> {
    group.place(pid)?;
    remaining(deadline)?;
    gate.write_all(b"g")?;
    confirm_exec(deadline, |timeout, bytes| {
        gate.set_read_timeout(Some(timeout))?;
        gate.read(bytes)
    })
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
    super::facts::dispatch().or_else(dispatch_placed_case)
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
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let fd = rustix::io::fcntl_dupfd_cloexec(io::stdin(), 3)?;
    let mut gate = UnixStream::from(fd);
    let mut go = [0];
    gate.read_exact(&mut go)?;
    if go != *b"g" {
        return Err(io::ErrorKind::InvalidData.into());
    }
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
    gate.write_all(b"r")?;
    let failure = command.exec();
    let _ = gate.write_all(b"e");
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_exec_reads_retry_interruptions_without_resetting_the_deadline() {
        let (mut control, child) = UnixStream::pair().unwrap();
        (&child).write_all(b"r").unwrap();
        drop(child); // Closing the CLOEXEC descriptor is the exec acknowledgement.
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
}
