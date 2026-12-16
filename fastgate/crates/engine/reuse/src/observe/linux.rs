//! Arming and finishing on Linux: the bound in time, the watches and the reading thread.

use std::thread::{self, JoinHandle};

use rustix::{
    event::{EventfdFlags, eventfd},
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags},
    io::write,
    time::{ClockId, clock_getres, clock_gettime},
};

use super::{Gap, Observed, Watched, drain::drain, table::Table, walk};

pub(super) struct Armed {
    before: (i64, i64),
    gaps: Vec<Gap>,
    /// None when there is nothing to watch, or watching could not start.
    running: Option<Running>,
}

impl Armed {
    pub(super) fn arm(watched: Watched<'_>, bound: usize) -> Self {
        let before = before_now();
        let mut gaps = Vec::new();
        let running = start(watched, bound, &mut gaps).unwrap_or_else(|why| {
            gaps.push(Gap::Unavailable(why));
            None
        });
        Self {
            before,
            gaps,
            running,
        }
    }

    pub(super) fn finish(self) -> Observed {
        let Self {
            before,
            gaps,
            running,
        } = self;
        let mut observed = Observed {
            before,
            gaps,
            ..Observed::default()
        };
        if let Some(mut running) = running {
            match running.halt() {
                Some(table) => table.conclude(&mut observed),
                None => observed
                    .gaps
                    .push(Gap::Lost("the event reader failed".to_owned())),
            }
        }
        observed
    }
}

/// The armed moment less one tick of the coarse clock. The kernel stamps a change with that
/// clock, which can lag the precise one by a tick, so a file changed in the tick around arming
/// must not look older than the armed moment.
pub(super) fn before_now() -> (i64, i64) {
    let now = clock_gettime(ClockId::Realtime);
    let tick = clock_getres(ClockId::RealtimeCoarse);
    let (secs, nanos) = (now.tv_sec - tick.tv_sec, now.tv_nsec - tick.tv_nsec);
    if nanos < 0 {
        (secs - 1, nanos + 1_000_000_000)
    } else {
        (secs, nanos)
    }
}

/// Lists and watches the folders, then starts the reader. Nothing to watch opens no inotify
/// instance, and no folder watched starts no thread.
fn start(
    watched: Watched<'_>,
    bound: usize,
    gaps: &mut Vec<Gap>,
) -> Result<Option<Running>, String> {
    if watched.roots.is_empty() && watched.files.is_empty() {
        return Ok(None);
    }
    let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
        .map_err(|error| format!("inotify_init1: {error}"))?;
    let mut table = Table::default();
    walk::walk(
        &inotify,
        watched.roots,
        watched.prune,
        bound,
        &mut table,
        gaps,
    );
    walk::files(&inotify, watched.files, bound, &mut table, gaps);
    if table.folders.is_empty() {
        return Ok(None);
    }
    let stop = eventfd(0, EventfdFlags::CLOEXEC).map_err(|error| format!("eventfd: {error}"))?;
    let signal = stop
        .try_clone()
        .map_err(|error| format!("eventfd: {error}"))?;
    let thread = thread::Builder::new()
        .name("fastgate-observe".to_owned())
        .spawn(move || drain(inotify, stop, table))
        .map_err(|error| format!("starting a thread: {error}"))?;
    Ok(Some(Running {
        signal,
        thread: Some(thread),
    }))
}

struct Running {
    signal: OwnedFd,
    thread: Option<JoinHandle<Table>>,
}

impl Running {
    /// Signals the reader, which empties the queue before it hands the table back. If the
    /// signal cannot be sent, the reader is left behind rather than waited on forever.
    fn halt(&mut self) -> Option<Table> {
        let thread = self.thread.take()?;
        write(&self.signal, &1_u64.to_ne_bytes()).ok()?;
        thread.join().ok()
    }
}

/// An observer dropped without `finish` still stops its reader.
impl Drop for Running {
    fn drop(&mut self) {
        self.halt();
    }
}
