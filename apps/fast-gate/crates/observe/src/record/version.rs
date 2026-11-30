//! A version check owns its process group until both the exit and the output are known.

use crate::probe;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_setfl},
    io::Errno,
    process::{PidfdFlags, pidfd_open},
};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::Instant,
};

const PREFIX: &[u8] = b"strace -- version 7.0\n";
const MAX_OUTPUT: usize = 4096;

pub(super) fn supported(tracer: &str, until: Instant) -> io::Result<bool> {
    static VERIFIED: OnceLock<()> = OnceLock::new();
    probe::remaining(until)?;
    if VERIFIED.get().is_some() {
        return Ok(true);
    }
    let mut command = Command::new(tracer);
    command.env_clear().arg("--version");
    let valid = probe::within(until, move || check(command, until))??;
    if valid {
        let _ = VERIFIED.set(());
    }
    Ok(valid)
}

fn check(mut command: Command, until: Instant) -> io::Result<bool> {
    probe::remaining(until)?;
    let mut child = command
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()?;
    let collected = collect(&mut child, until);
    // Keep the leader waitable while signalling its own group, even when a descendant
    // retained the stdout pipe after the leader exited.
    let _ = killpg(Pid::from_raw(child.id() as i32), Signal::SIGKILL);
    let exit = child.wait();
    Ok(collected?.starts_with(PREFIX) && exit?.success())
}

fn collect(child: &mut Child, until: Instant) -> io::Result<Vec<u8>> {
    let pidfd = pidfd_open(rustix::process::Pid::from_child(child), PidfdFlags::empty())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing tracer output"))?;
    fcntl_setfl(&stdout, OFlags::NONBLOCK)?;
    let mut bytes = Vec::new();
    let (mut eof, mut exited) = (false, false);
    while !eof || !exited {
        let mut events = Vec::with_capacity(2);
        if !eof {
            events.push(PollFd::new(&stdout, PollFlags::IN));
        }
        if !exited {
            events.push(PollFd::new(&pidfd, PollFlags::IN));
        }
        let limit = Timespec::try_from(probe::remaining(until)?)
            .map_err(|_| io::Error::other("invalid tracer version probe deadline"))?;
        match poll(&mut events, Some(&limit)) {
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) => {}
        }
        let read = !eof && !events[0].revents().is_empty();
        exited |= !exited
            && events
                .last()
                .is_some_and(|event| event.revents().contains(PollFlags::IN));
        if read {
            eof = read_output(&mut stdout, &mut bytes)?;
        }
    }
    Ok(bytes)
}

fn read_output(stdout: &mut impl Read, bytes: &mut Vec<u8>) -> io::Result<bool> {
    let mut buffer = [0; 1024];
    match stdout.read(&mut buffer) {
        Ok(0) => Ok(true),
        Ok(count) if bytes.len() + count <= MAX_OUTPUT => {
            bytes.extend_from_slice(&buffer[..count]);
            Ok(false)
        }
        Ok(_) => Err(io::Error::other("tracer version output exceeded its limit")),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_tracer_child_holding_version_output_cannot_extend_its_deadline() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf 'strace -- version 7.0\\n'; /bin/sleep 60 &"]);
        let start = Instant::now();
        let error = check(command, start + Duration::from_millis(200)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
