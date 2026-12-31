//! Arming and finishing on Linux: the bound in time, the watches and the reading thread.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
};

use rustix::{
    event::{EventfdFlags, eventfd},
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags, ReadFlags},
    io::write,
};

use super::{Gap, Observed, Watched, drain::drain, table::Table, walk};
use walk::wide::Directory;

pub(super) struct Armed {
    observed: Observed,
    directories: Vec<Directory>,
    /// None when there is nothing to watch, or watching could not start.
    running: Option<Running>,
}

impl Armed {
    pub(super) fn arm(watched: Watched<'_>, bound: usize, wide: bool) -> Self {
        let mut observed = Observed {
            before: before_now(),
            ..Observed::default()
        };
        let mut directories = Vec::new();
        let running =
            start(watched, bound, wide, &mut observed, &mut directories).unwrap_or_else(|why| {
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

    #[cfg(test)]
    pub(super) fn queues(&self) -> usize {
        self.running.as_ref().map_or(0, |running| running.queues)
    }

    pub(super) fn finish(self) -> Observed {
        let Self {
            mut observed,
            running,
            directories,
        } = self;
        let mut cleanup = Cleanup::default();
        if let Some(mut running) = running {
            match running.halt() {
                Some(table) => cleanup = table.conclude(&mut observed),
                None => observed
                    .gaps
                    .push(Gap::Lost("the event reader failed".to_owned())),
            }
        }
        Directory::verify(&directories, "during the audit", &mut observed, &cleanup);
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
/// instance, and no folder watched starts no thread. Ordinary watches open two inotify instances
/// and distribute folders across both so a burst on one queue is half as likely to overflow.
fn start(
    watched: Watched<'_>,
    bound: usize,
    wide: bool,
    observed: &mut Observed,
    directories: &mut Vec<Directory>,
) -> Result<Option<Running>, String> {
    if !wide && watched.roots.is_empty() && watched.files.is_empty() {
        return Ok(None);
    }
    let first = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
        .map_err(|error| format!("inotify_init1: {error}"))?;
    let mut queues = vec![first];
    if !wide && let Ok(second) = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK) {
        queues.push(second);
    }
    let mut table = Table::default();
    if wide {
        table.wide = true;
        *directories = walk::wide::arm(&queues[0], &watched, bound, &mut table, observed);
    } else {
        walk::walk(&queues, &watched, bound, &mut table, &mut observed.gaps);
    }
    walk::files(
        &queues,
        watched.files,
        bound,
        &mut table,
        &mut observed.gaps,
    );
    if table.folders.is_empty() {
        return Ok(None);
    }
    reader(queues, table, wide).map(Some)
}

/// The audit may launch a busy target immediately. Wait for its reader to be ready to drain.
fn reader(queues: Vec<OwnedFd>, table: Table, wide: bool) -> Result<Running, String> {
    #[cfg(test)]
    let count = queues.len();
    let stop = eventfd(0, EventfdFlags::CLOEXEC).map_err(|error| format!("eventfd: {error}"))?;
    let signal = stop
        .try_clone()
        .map_err(|error| format!("eventfd: {error}"))?;
    let (ready, started) = wide.then(|| mpsc::sync_channel(0)).unzip();
    let thread = thread::Builder::new()
        .name("fastgate-observe".to_owned())
        .spawn(move || drain(queues, stop, table, ready))
        .map_err(|error| format!("starting a thread: {error}"))?;
    if let Some(started) = started {
        started
            .recv()
            .map_err(|_| "the event reader failed to start")?;
    }
    Ok(Running {
        signal,
        thread: Some(thread),
        #[cfg(test)]
        queues: count,
    })
}

struct Running {
    signal: OwnedFd,
    thread: Option<JoinHandle<Table>>,
    #[cfg(test)]
    queues: usize,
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

thread_local! {
    static OUTPUTS: Cell<Vec<PathBuf>> = const { Cell::new(Vec::new()) };
}

/// Supply the target's whole output paths only while this thread arms its audit. An
/// ordinary watch or a recipe armed separately never inherits them.
pub fn with_output_folders(paths: Vec<PathBuf>, arm: impl FnOnce()) {
    struct Restore(Vec<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OUTPUTS.set(std::mem::take(&mut self.0));
        }
    }
    let _restore = Restore(OUTPUTS.replace(paths));
    arm();
}

/// An audit keeps watching the original files in a declared output. If the command cleans
/// that tree, a watch on its parent must also see the removal by name. A change to any
/// sibling still breaks coverage, even if the command puts it back before it exits.
#[derive(Debug, Default)]
pub(super) struct Cleanup {
    outputs: BTreeMap<PathBuf, BTreeSet<OsString>>,
    changed: BTreeSet<PathBuf>,
    deleted: BTreeSet<PathBuf>,
}

impl Cleanup {
    pub(super) fn take() -> Self {
        let mut cleanup = Self::default();
        for path in OUTPUTS.take() {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                cleanup
                    .outputs
                    .entry(parent.to_owned())
                    .or_default()
                    .insert(name.to_owned());
            }
        }
        cleanup
    }

    pub(super) fn parent(&self, path: &Path) -> bool {
        self.outputs.contains_key(path)
    }

    /// Only the parents of declared outputs subscribe to name events.
    pub(super) fn accepts(&mut self, parent: &Path, mask: ReadFlags, name: &CStr) -> bool {
        if !mask.contains(ReadFlags::ISDIR)
            || !mask.intersects(ReadFlags::DELETE | ReadFlags::CREATE)
        {
            return false;
        }
        let name = OsStr::from_bytes(name.to_bytes());
        if !self
            .outputs
            .get(parent)
            .is_some_and(|names| names.contains(name))
        {
            return false;
        }
        self.changed.insert(parent.to_owned());
        if mask.contains(ReadFlags::DELETE) {
            self.deleted.insert(parent.join(name));
        }
        true
    }

    pub(super) fn changed(&self, parent: &Path) -> bool {
        self.changed.contains(parent)
    }

    pub(super) fn removed(&self, path: &Path) -> bool {
        !self.deleted.is_empty() && path.ancestors().any(|p| self.deleted.contains(p))
    }
}
