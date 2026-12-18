//! A runner's cgroup can wake its owner as soon as the last process exits. Only the
//! directory's unlink proves retirement, so still check the pin if no notification comes.

use crate::isolation::systemd::cgroup;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Mode, OFlags, openat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RECHECK: Duration = Duration::from_millis(20);

pub(super) fn wait_for_unlink(
    pin: &Arc<OwnedFd>,
    deadline: Instant,
    mut removed: impl FnMut() -> bool,
) -> bool {
    if removed() {
        return true;
    }
    let group = Arc::clone(pin);
    let mut events = cgroup::within(deadline, move || {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        arm(openat(group.as_ref(), "cgroup.events", flags, Mode::empty())?.into())
    });
    while let Ok(file) = events {
        // Check after arming, so an unlink before the read cannot be missed. Wait outside
        // the bounded I/O pool so the other runners can still check their own pins.
        if removed() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        match changed(&file, deadline) {
            Ok(false) => fastgate_base::trace::record_poll_wakeup(),
            Ok(true) | Err(Errno::INTR) => {}
            Err(_) => break,
        }
        events = cgroup::within(deadline, move || arm(file));
    }
    // An unavailable watch says nothing about the directory, even if the file disappeared.
    crate::isolation::poll::wait_until(deadline, RECHECK, removed)
}

/// Reading the file acknowledges the current event. Even a populated count of zero only
/// says the group is empty, so the contents never decide whether its directory is gone.
fn arm(mut file: File) -> io::Result<File> {
    file.rewind()?;
    if file.read(&mut [0; 4096])? == 0 {
        return Err(io::Error::other("empty cgroup.events"));
    }
    Ok(file)
}

fn changed(file: &impl AsFd, deadline: Instant) -> rustix::io::Result<bool> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(false);
    }
    let timeout = Timespec::try_from(remaining.min(RECHECK)).expect("bounded event wait");
    let event = PollFd::new(file, PollFlags::PRI | PollFlags::ERR);
    poll(&mut [event], Some(&timeout)).map(|count| count != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_poll_error_wakes_the_wait_but_never_extends_the_deadline() {
        let (reader, writer) = io::pipe().expect("event fixture");
        // A pipe writer reports POLLERR when its reader closes.
        drop(reader);
        assert!(changed(&writer, Instant::now() + Duration::from_secs(2)).unwrap());
        assert!(!changed(&writer, Instant::now()).unwrap());
    }

    #[test]
    fn an_empty_group_is_not_an_unlinked_group() {
        let dir = tempfile::tempdir().expect("group");
        let path = dir.path().join("cgroup.events");
        std::fs::write(&path, "populated 0\n").unwrap();
        let file = arm(File::open(path).unwrap()).unwrap();
        arm(file).expect("a second look rewinds the file");
        let pin = Arc::new(File::open(dir.path()).unwrap().into());
        let deadline = Instant::now() + RECHECK;
        assert!(!wait_for_unlink(&pin, deadline, || cgroup::unlinked(&pin).unwrap()));
        assert!(Instant::now() >= deadline);
    }
}
