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

/// Runs until `stop` is readable, then reads what is still queued and hands the table back.
pub(super) fn drain(
    inotify: OwnedFd,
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
    loop {
        let mut fds = [
            PollFd::new(&inotify, PollFlags::IN),
            PollFd::new(&stop, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => {
                table.lose(format!("waiting for events failed: {error}"));
                return table;
            }
        }
        let stopping = !fds[1].revents().is_empty();
        if let Err(error) = read_ready(&inotify, &mut buffer, &mut table) {
            table.lose(format!("reading events failed: {error}"));
            return table;
        }
        if stopping {
            return table;
        }
    }
}

/// Drains all queued events from a non-blocking inotify descriptor without waiting.
pub(super) fn drain_now(
    inotify: impl AsFd,
    buffer: &mut [MaybeUninit<u8>],
    table: &mut Table,
) {
    if let Err(error) = read_ready(inotify, buffer, table) {
        table.lose(format!("reading events failed: {error}"));
    }
}

/// Reads until the queue is empty. The descriptor is non-blocking, so an empty queue ends it.
fn read_ready(
    inotify: impl AsFd,
    buffer: &mut [MaybeUninit<u8>],
    table: &mut Table,
) -> Result<(), Errno> {
    let mut reader = Reader::new(inotify, buffer);
    loop {
        match reader.next() {
            Ok(event) => table.record(event.wd(), event.events(), event.file_name()),
            Err(Errno::WOULDBLOCK) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error),
        }
    }
}
