//! The thread that empties the kernel's event queue while the run goes on, so the queue never
//! fills. It blocks until an event or the stop signal arrives; it never sleeps or polls on a timer.

use std::{mem::MaybeUninit, sync::mpsc::SyncSender};

use rustix::{
    event::{PollFd, PollFlags, poll},
    fd::{AsFd, OwnedFd},
    fs::inotify::Reader,
    io::Errno,
};

use super::table::Table;

/// Room for a few thousand events per read, so a burst costs few wake-ups.
pub(super) const BUFFER: usize = 64 * 1024;

/// Runs until `stop` is readable, then empties every queue and hands the table back.
pub(super) fn drain(
    queues: Vec<OwnedFd>,
    stop: OwnedFd,
    mut table: Table,
    ready: Option<SyncSender<()>>,
) -> Table {
    let mut buffer = vec![MaybeUninit::<u8>::uninit(); BUFFER];
    if let Some(ready) = ready
        && ready.send(()).is_err()
    {
        return table;
    }
    let mut fds: Vec<PollFd<'_>> = queues
        .iter()
        .map(|fd| PollFd::new(fd, PollFlags::IN))
        .chain(std::iter::once(PollFd::new(&stop, PollFlags::IN)))
        .collect();
    loop {
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => {
                table.lose(format!("waiting for events failed: {error}"));
                return table;
            }
        }
        let stopping = !fds[queues.len()].revents().is_empty();
        for (index, fd) in queues.iter().enumerate() {
            if !stopping && fds[index].revents().is_empty() {
                continue;
            }
            if let Err(error) = read_ready(fd, index as u8, &mut buffer, &mut table) {
                table.lose(format!("reading events failed: {error}"));
                return table;
            }
        }
        if stopping {
            return table;
        }
    }
}

/// Drains all queued events from every non-blocking inotify descriptor without waiting.
pub(super) fn drain_all(queues: &[OwnedFd], buffer: &mut [MaybeUninit<u8>], table: &mut Table) {
    for (index, fd) in queues.iter().enumerate() {
        if let Err(error) = read_ready(fd, index as u8, buffer, table) {
            table.lose(format!("reading events failed: {error}"));
            return;
        }
    }
}

/// Reads until the queue is empty. The descriptor is non-blocking, so an empty queue ends it.
fn read_ready(
    inotify: impl AsFd,
    queue: u8,
    buffer: &mut [MaybeUninit<u8>],
    table: &mut Table,
) -> Result<(), Errno> {
    let mut reader = Reader::new(inotify, buffer);
    loop {
        match reader.next() {
            Ok(event) => table.record(queue, event.wd(), event.events(), event.file_name()),
            Err(Errno::WOULDBLOCK) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error),
        }
    }
}
