//! Arming and finishing on Linux: the bound in time, the watches and the reading thread.

use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
};

use rustix::{
    event::{EventfdFlags, eventfd},
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags},
    io::write,
};

use super::{Gap, Observed, Together, Watched, drain::drain, table::Table, walk};
use walk::wide::Directory;

pub(super) struct Armed {
    observed: Observed,
    directories: Vec<Directory>,
    /// None when there is nothing to watch, or watching could not start.
    running: Option<Running>,
}

impl Armed {
    pub(super) fn arm(
        watched: Watched<'_>,
        bound: usize,
        together: Option<Together<'_>>,
        wide: bool,
    ) -> Self {
        let mut observed = Observed {
            before: before_now(),
            ..Observed::default()
        };
        let mut directories = Vec::new();
        let limits = (bound, together);
        let running =
            start(watched, limits, wide, &mut observed, &mut directories).unwrap_or_else(|why| {
                observed.gaps.push(Gap::Unavailable(why));
                None
            });
        Directory::check(&directories, "while setting up the audit", &mut observed);
        Self {
            observed,
            running,
            directories,
        }
    }

    pub(super) fn finish(self) -> Observed {
        let Self {
            mut observed,
            running,
            directories,
        } = self;
        if let Some(mut running) = running {
            match running.halt() {
                Some(table) => table.conclude(&mut observed),
                None => observed
                    .gaps
                    .push(Gap::Lost("the event reader failed".to_owned())),
            }
        }
        Directory::check(&directories, "during the audit", &mut observed);
        observed
    }
}

/// The armed moment on the clock a change time is told by, so a file changed at or after arming
/// never shows a time before this one. A file changed in the same tick just before arming shows
/// this very time, which is not before it, so it counts as changed.
pub(super) fn before_now() -> (i64, i64) {
    fastgate_base::fs::file::stamped_now()
}

/// Lists and watches the folders, then starts the reader. Nothing to watch opens no inotify
/// instance, and no folder watched starts no thread.
fn start(
    watched: Watched<'_>,
    (bound, together): (usize, Option<Together<'_>>),
    wide: bool,
    observed: &mut Observed,
    directories: &mut Vec<Directory>,
) -> Result<Option<Running>, String> {
    if !wide && watched.roots.is_empty() && watched.files.is_empty() {
        return Ok(None);
    }
    let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
        .map_err(|error| format!("inotify_init1: {error}"))?;
    let mut table = Table::default();
    if wide {
        table.wide = true;
        *directories = walk::wide::arm(&inotify, &watched, bound, &mut table, observed);
    } else {
        let limits = (bound, together);
        walk::walk(&inotify, &watched, limits, &mut table, &mut observed.gaps);
    }
    walk::files(
        &inotify,
        watched.files,
        bound,
        &mut table,
        &mut observed.gaps,
    );
    if table.folders.is_empty() {
        return Ok(None);
    }
    reader(inotify, table, wide).map(Some)
}

/// The audit may launch a busy target immediately. Wait for its reader to be ready to drain.
fn reader(inotify: OwnedFd, table: Table, wide: bool) -> Result<Running, String> {
    let stop = eventfd(0, EventfdFlags::CLOEXEC).map_err(|error| format!("eventfd: {error}"))?;
    let signal = stop
        .try_clone()
        .map_err(|error| format!("eventfd: {error}"))?;
    let (ready, started) = wide.then(|| mpsc::sync_channel(0)).unzip();
    let thread = thread::Builder::new()
        .name("fastgate-observe".to_owned())
        .spawn(move || drain(inotify, stop, table, ready))
        .map_err(|error| format!("starting a thread: {error}"))?;
    if let Some(started) = started {
        started
            .recv()
            .map_err(|_| "the event reader failed to start")?;
    }
    Ok(Running {
        signal,
        thread: Some(thread),
    })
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
