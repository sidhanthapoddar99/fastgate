//! Fork events from a kqueue: each member is watched for `NOTE_FORK` and `NOTE_EXIT`, so a child
//! is looked up by its parent as soon as it is made, not at the next scan.

use super::watch::{Event, ForkEvents};
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue as Queue};
use std::time::Duration;

/// A kqueue that reports the forks and exits of the processes it watches.
pub(super) struct Kqueue(Queue);

impl Kqueue {
    pub(super) fn new() -> Result<Self, String> {
        Queue::new()
            .map(Self)
            .map_err(|e| format!("a kqueue could not be made: {e}"))
    }

    /// Blocks until a watched process forks or exits, or `wait` elapses.
    pub(super) fn wait(&mut self, wait: Duration) -> Result<Vec<Event>, String> {
        let mut events = empty_batch();
        match self.0.kevent(&[], &mut events, Some(timespec(wait))) {
            Ok(got) => Ok(decode(&events[..got])),
            Err(nix::errno::Errno::EINTR) => Ok(Vec::new()),
            Err(e) => Err(format!("the kqueue could not be waited on: {e}")),
        }
    }
}

fn zero() -> nix::libc::timespec {
    timespec(Duration::ZERO)
}

fn timespec(wait: Duration) -> nix::libc::timespec {
    nix::libc::timespec {
        tv_sec: nix::libc::time_t::try_from(wait.as_secs()).unwrap_or(nix::libc::time_t::MAX),
        tv_nsec: wait.subsec_nanos() as nix::libc::c_long,
    }
}

fn empty_batch() -> [KEvent; 32] {
    [KEvent::new(
        0,
        EventFilter::EVFILT_PROC,
        EvFlags::empty(),
        FilterFlag::empty(),
        0,
        0,
    ); 32]
}

fn decode(events: &[KEvent]) -> Vec<Event> {
    events
        .iter()
        .map(|event| Event {
            pid: u32::try_from(event.ident()).unwrap_or(u32::MAX),
            forked: event.fflags().contains(FilterFlag::NOTE_FORK),
        })
        .collect()
}

impl ForkEvents for Kqueue {
    fn watch(&mut self, pid: u32) -> Result<(), String> {
        let change = KEvent::new(
            pid as usize,
            EventFilter::EVFILT_PROC,
            EvFlags::EV_ADD | EvFlags::EV_CLEAR,
            FilterFlag::NOTE_FORK | FilterFlag::NOTE_EXIT,
            0,
            0,
        );
        match self.0.kevent(&[change], &mut [], Some(zero())) {
            Ok(_) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(e) => Err(format!("process {pid} could not be watched: {e}")),
        }
    }

    fn drain(&mut self) -> Result<Vec<Event>, String> {
        let mut out = Vec::new();
        loop {
            let mut events = empty_batch();
            let got = match self.0.kevent(&[], &mut events, Some(zero())) {
                Ok(got) => got,
                Err(nix::errno::Errno::EINTR) => continue,
                Err(e) => return Err(format!("the kqueue could not be read: {e}")),
            };
            out.extend(decode(&events[..got]));
            if got < events.len() {
                return Ok(out);
            }
        }
    }

    fn wait(&mut self, wait: Duration) -> Result<Vec<Event>, String> {
        Self::wait(self, wait)
    }
}
