//! Direct child wait ownership, including optional work abandoned at its cutoff.

use fastgate_process::process::reaper;
use rustix::{
    event::{PollFd, PollFlags, poll},
    process::{Pid, PidfdFlags, pidfd_open},
    time::Timespec,
};
use std::{
    io,
    os::fd::OwnedFd,
    process::{Child, Command},
    time::Instant,
};

pub(super) struct Decoder(Option<Child>);

impl Decoder {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        reaper::spawn(command).map(|child| Self(Some(child)))
    }

    pub(super) fn settle(&mut self, deadline: Instant) -> io::Result<()> {
        let child = self
            .0
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let fd = pidfd_open(Pid::from_child(child), PidfdFlags::empty())?;
        wait_for_exit(&fd, deadline)?;
        let status = child.wait()?;
        self.0 = None;
        if !status.success() {
            return Err(io::Error::other(
                "the Rust decoder did not exit successfully",
            ));
        }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            reaper::abandon(child);
        }
    }
}

fn wait_for_exit(fd: &OwnedFd, deadline: Instant) -> io::Result<()> {
    loop {
        let left = crate::probe::remaining(deadline)?;
        let interval = Timespec {
            tv_sec: i64::try_from(left.as_secs()).map_err(io::Error::other)?,
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut watched = [PollFd::new(fd, PollFlags::IN)];
        match poll(&mut watched, Some(&interval)) {
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) if watched[0].revents().contains(PollFlags::IN) => return Ok(()),
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(rustix::io::Errno::INTR) => {}
            Err(why) => return Err(why.into()),
        }
    }
}
