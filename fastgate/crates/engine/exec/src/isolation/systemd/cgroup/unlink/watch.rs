//! Wakes a wait for the end of a cgroup when its directory is removed. The group's own files
//! cannot do that: `cgroup.events` tells when the last process has left, and systemd removes the
//! directory only after that.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use std::ffi::{CStr, OsString};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often a wait looks for itself when no watch could be made.
const LOOK: Duration = Duration::from_millis(20);
/// How often it looks beside a watch, should an event ever be missing.
const LOOK_BESIDE_WATCH: Duration = Duration::from_millis(200);

/// A watch on the directory that holds a pinned group. It only ends a wait early: whether the group
/// is gone is always read from the pin.
#[derive(Debug, Default)]
pub struct Removal(Option<Watched>);

#[derive(Debug)]
struct Watched {
    events: OwnedFd,
    /// The group's own name, because its neighbours end in the same directory.
    name: OsString,
}

impl Removal {
    /// Watches for the end of `group`. Look at the group once more after this, because it may have
    /// ended before the watch began. Without a watch, for example at the account's limit of them,
    /// [`Removal::wait`] only sleeps.
    pub fn of(group: &OwnedFd) -> Self {
        Self(watch(group).ok())
    }

    /// Waits until the group's directory is removed, for one step and at most `limit`.
    pub fn wait(&self, limit: Duration) {
        let step = self.0.as_ref().map_or(LOOK, |_| LOOK_BESIDE_WATCH);
        self.wait_at_most(step.min(limit));
    }

    /// As [`Removal::wait`], for a caller that must also look at something no event tells.
    pub fn wait_and_look(&self, limit: Duration) {
        self.wait_at_most(LOOK.min(limit));
    }

    fn wait_at_most(&self, limit: Duration) {
        let end = Instant::now() + limit;
        let watched = self.0.as_ref();
        if watched.is_none_or(|watched| watched.until(end).is_err()) {
            std::thread::sleep(end.saturating_duration_since(Instant::now()));
        }
    }
}

impl Watched {
    fn until(&self, end: Instant) -> rustix::io::Result<()> {
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            let left = Timespec::try_from(left).map_err(|_| Errno::INVAL)?;
            let mut waited = [PollFd::new(&self.events, PollFlags::IN)];
            match poll(&mut waited, Some(&left)) {
                Ok(0) => return Ok(()),
                Ok(_) if self.names_the_group()? => return Ok(()),
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads one buffer of events, so neighbours that keep ending cannot hold it. Lost events could
    /// have named the group.
    fn names_the_group(&self) -> rustix::io::Result<bool> {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(&self.events, &mut buffer);
        let mut named = false;
        loop {
            match events.next() {
                Ok(event) => {
                    let ours = |name: &CStr| name.to_bytes() == self.name.as_bytes();
                    named |= event.file_name().is_some_and(ours)
                        || event.events().contains(ReadFlags::QUEUE_OVERFLOW);
                    if events.is_buffer_empty() {
                        return Ok(named);
                    }
                }
                Err(Errno::AGAIN) => return Ok(named),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

fn watch(group: &OwnedFd) -> rustix::io::Result<Watched> {
    let pin = PathBuf::from(format!("/proc/self/fd/{}", group.as_raw_fd()));
    let path = std::fs::read_link(&pin)
        .map_err(|error| Errno::from_io_error(&error).unwrap_or(Errno::IO))?;
    let name = path.file_name().ok_or(Errno::INVAL)?.to_owned();
    let events = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    // The way up goes through the pin, so a directory that took its name is never watched for it.
    let flags = WatchFlags::DELETE | WatchFlags::ONLYDIR;
    inotify::add_watch(&events, pin.join(".."), flags)?;
    Ok(Watched { events, name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    fn group(root: &std::path::Path, name: &str) -> (PathBuf, OwnedFd) {
        let path = root.join(name);
        fs::create_dir(&path).expect("a group");
        let pin = File::open(&path).expect("its pin").into();
        (path, pin)
    }

    fn timed(watch: &Removal, limit: Duration) -> Duration {
        let began = Instant::now();
        watch.wait_at_most(limit);
        began.elapsed()
    }

    #[test]
    fn only_the_end_of_the_group_itself_ends_the_wait() {
        let root = tempfile::tempdir().expect("parent");
        let (own, pin) = group(root.path(), "own");
        let (neighbour, _) = group(root.path(), "own-1");
        let watch = Removal::of(&pin);
        assert!(watch.0.is_some());
        fs::remove_dir(neighbour).expect("a neighbour ends");
        let short = Duration::from_millis(30);
        assert!(timed(&watch, short) >= short);
        fs::remove_dir(own).expect("the group ends");
        let long = Duration::from_secs(20);
        assert!(timed(&watch, long) < long / 2);
    }

    /// Neighbours that end faster than their events are read must not hold the wait, so it reads
    /// none once its time is over.
    #[test]
    fn a_wait_whose_time_is_over_leaves_the_events_of_neighbours() {
        let root = tempfile::tempdir().expect("parent");
        let (_own, pin) = group(root.path(), "own");
        let watch = Removal::of(&pin);
        for n in 0..500 {
            let (neighbour, _) = group(root.path(), &format!("neighbour-{n}"));
            fs::remove_dir(neighbour).expect("a neighbour ends");
        }
        let watched = watch.0.as_ref().expect("a watch");
        watched.until(Instant::now()).expect("a wait");
        let mut left = [PollFd::new(&watched.events, PollFlags::IN)];
        assert_eq!(poll(&mut left, Some(&Timespec::default())), Ok(1));
    }

    #[test]
    fn a_wait_without_a_watch_or_with_a_broken_one_still_takes_its_time() {
        let not_events = File::open("/dev/null").expect("no event file").into();
        let broken = Watched {
            events: not_events,
            name: "own".into(),
        };
        for watch in [Removal::default(), Removal(Some(broken))] {
            let limit = Duration::from_millis(30);
            assert!(timed(&watch, limit) >= limit);
        }
    }
}
