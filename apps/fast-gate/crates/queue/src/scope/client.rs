//! A user-manager client has one process and output deadline.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 16 * 1024;
pub(super) const TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn run(
    cmd: &mut Command,
    capture: bool,
    timeout: Duration,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let timeout = crate::bounded_io::remaining(timeout);
    let end = Instant::now() + timeout;
    let mut command = std::mem::replace(cmd, Command::new("/bin/false"));
    command
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null());
    let mut child = crate::launch::spawn_bounded(command, timeout)?;
    let result = collect(&mut child, end);
    if result.is_err() {
        let _ = child.kill();
        let _ = std::thread::Builder::new().spawn(move || child.wait());
    }
    result
}

fn collect(child: &mut Child, end: Instant) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut pipe = child.stdout.take();
    if let Some(pipe) = &pipe {
        let flags = rustix::fs::fcntl_getfl(pipe)?;
        rustix::fs::fcntl_setfl(pipe, flags | rustix::fs::OFlags::NONBLOCK)?;
    }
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
                Ok(n) if n + buf.len() <= MAX_OUTPUT => buf.extend_from_slice(&chunk[..n]),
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
        std::thread::sleep(
            end.saturating_duration_since(now)
                .min(Duration::from_millis(5)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_with_open_output_cannot_hold_the_join() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 1 & exit 0"]);
        let d = run(&mut cmd, true, Duration::from_millis(100)).expect_err("open stdout");
        assert_eq!(d.kind(), io::ErrorKind::TimedOut);
    }
}
