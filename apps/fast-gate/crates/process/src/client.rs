//! A user-manager client has one process and output deadline.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 16 * 1024;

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
    let end = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::other("systemd client time limit is too large"))?;
    let mut command = std::mem::replace(cmd, Command::new("/bin/false"));
    command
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
    let mut child = spawn(command, end.saturating_duration_since(Instant::now()))?;
    let result = collect(&mut child, capture, end);
    if result.is_err() {
        stop(child);
    }
    result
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
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "systemd client deadline elapsed",
            ));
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

pub fn spawn(mut cmd: Command, wait: Duration) -> io::Result<Child> {
    let (send, recv) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("fast-gate-spawn".into())
        .spawn(move || {
            if let Err(std::sync::mpsc::SendError(Ok(child))) = send.send(cmd.spawn()) {
                stop(child);
            }
        })?;
    recv.recv_timeout(wait)
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed"))?
}

pub fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = std::thread::Builder::new().spawn(move || child.wait());
}

/// Read a small set of manager properties through the same bounded client as creation.
pub fn properties(
    cmd: &mut Command,
    unit: &str,
    names: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    cmd.args(["--user", "show"]);
    for name in names {
        cmd.args(["-p", name]);
    }
    let (status, stdout) = run(cmd.args(["--", unit]), Capture::Stdout, timeout)
        .map_err(|e| format!("systemctl for {unit}: {e}"))?;
    let text = String::from_utf8(stdout).map_err(|e| format!("systemctl for {unit}: {e}"))?;
    if !status.success() && property(&text, "LoadState") != Some("not-found") {
        return Err(format!("cannot read {unit} from systemd: {status}"));
    }
    Ok(text)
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
    fn a_client_with_open_output_cannot_hold_the_join() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 1 & exit 0"]);
        let d =
            run(&mut cmd, Capture::Stdout, Duration::from_millis(100)).expect_err("open stdout");
        assert_eq!(d.kind(), io::ErrorKind::TimedOut);
    }
}
