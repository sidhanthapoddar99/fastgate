//! Observe tracked checkout edits and wait for a quiet window before speculative work.

mod events;
mod snapshot;
#[cfg(test)]
mod tests;

use events::Events;
use snapshot::{Checkout, Paths, Snapshot};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(2500);
const RESCAN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_WATCHES: usize = 1024;

#[derive(Clone, Debug)]
pub(super) struct Edits {
    pub(super) paths: Vec<String>,
    revision: u64,
}

pub(super) struct Watcher {
    checkout: Checkout,
    tracked: Snapshot,
    events: Option<Events>,
    watch_cap: usize,
    last_scan: Option<Instant>,
    pending: BTreeSet<String>,
    last_change: Option<Instant>,
    revision: u64,
}

impl Watcher {
    pub(super) fn new(root: &Path, tracked: Vec<String>) -> io::Result<Self> {
        Self::with_watch_cap(root, tracked, MAX_WATCHES)
    }

    fn with_watch_cap(root: &Path, tracked: Vec<String>, watch_cap: usize) -> io::Result<Self> {
        let checkout = Checkout::pin(root)?;
        let paths = snapshot::paths(tracked)?;
        let events = Events::start(&checkout, &paths, watch_cap);
        let tracked = checkout.snapshot(paths.iter())?;
        Ok(Self {
            checkout,
            tracked,
            events,
            watch_cap,
            last_scan: None,
            pending: BTreeSet::new(),
            last_change: None,
            revision: 0,
        })
    }

    /// Update the tracked inventory after the service reads a changed Git index.
    pub(super) fn refresh(&mut self, tracked: Vec<String>, now: Instant) -> io::Result<()> {
        let result = snapshot::paths(tracked).and_then(|paths| self.refresh_paths(paths, now));
        if result.is_err() {
            self.invalidate(now);
        }
        result
    }

    fn refresh_paths(&mut self, paths: Paths, now: Instant) -> io::Result<()> {
        if self.tracked.keys().eq(paths.iter()) {
            return Ok(());
        }
        self.observe(now, Scan::WhenDue)?;
        // Subscribe before sampling so a save during the inventory change still has a signal.
        let events = Events::start(&self.checkout, &paths, self.watch_cap);
        self.rescan(paths, now, BTreeSet::new(), false)?;
        self.events = events;
        Ok(())
    }

    /// A ready batch stays available until acknowledged. An edit extends a deferred batch.
    pub(super) fn ready(&mut self, now: Instant) -> io::Result<Option<Edits>> {
        self.observe(now, Scan::WhenDue)?;
        let quiet = self
            .last_change
            .is_some_and(|last| now.saturating_duration_since(last) >= QUIET);
        Ok((quiet && !self.pending.is_empty()).then(|| Edits {
            paths: self.pending.iter().cloned().collect(),
            revision: self.revision,
        }))
    }

    /// Check while the worker runs. A lost watch is itself an invalidation.
    pub(super) fn current(&mut self, edits: &Edits, now: Instant) -> io::Result<bool> {
        self.observe(now, Scan::WhenUnwatched)?;
        Ok(edits.revision == self.revision)
    }

    /// Check once more before publication, including changes an event source missed.
    pub(super) fn recheck(&mut self, edits: &Edits, now: Instant) -> io::Result<bool> {
        self.observe(now, Scan::Always)?;
        if edits.revision == self.revision && self.events.is_some() {
            self.observe(now, Scan::WhenDue)?;
        }
        Ok(edits.revision == self.revision)
    }

    pub(super) fn acknowledge(&mut self, edits: &Edits) {
        if edits.revision == self.revision {
            self.pending.clear();
            self.last_change = None;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn observe(&mut self, now: Instant, scan: Scan) -> io::Result<()> {
        let result = self.observe_checked(now, scan);
        if result.is_err() {
            self.invalidate(now);
        }
        result
    }

    fn invalidate(&mut self, now: Instant) {
        self.events = None;
        self.last_scan = None;
        self.note(BTreeSet::new(), true, now);
    }

    fn observe_checked(&mut self, now: Instant, scan: Scan) -> io::Result<()> {
        self.checkout.check()?;
        if let Some(events) = &self.events {
            let read = events.drain(&self.tracked);
            if read.lost {
                self.events = None;
            }
            if read.lost || scan == Scan::Always {
                let paths = self.tracked.keys().cloned().collect();
                return self.rescan(paths, now, read.paths, read.lost);
            }
            for name in &read.paths {
                *self
                    .tracked
                    .get_mut(name)
                    .expect("event was for a tracked path") =
                    self.checkout.stamp(Path::new(name))?;
            }
            self.note(read.paths, false, now);
        } else if scan != Scan::WhenDue
            || self
                .last_scan
                .is_none_or(|then| now.saturating_duration_since(then) >= RESCAN_INTERVAL)
        {
            let paths = self.tracked.keys().cloned().collect();
            self.rescan(paths, now, BTreeSet::new(), false)?;
        }
        Ok(())
    }

    fn rescan(
        &mut self,
        paths: Paths,
        now: Instant,
        mut names: BTreeSet<String>,
        lost: bool,
    ) -> io::Result<()> {
        let next = self.checkout.snapshot(paths.iter())?;
        names.extend(snapshot::difference(&self.tracked, &next));
        self.tracked = next;
        self.last_scan = Some(now);
        self.note(names, lost, now);
        Ok(())
    }

    fn note(&mut self, names: BTreeSet<String>, lost: bool, now: Instant) {
        if lost || !names.is_empty() {
            self.pending.extend(names);
            self.revision = self.revision.wrapping_add(1);
            self.last_change = Some(now);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    WhenDue,
    WhenUnwatched,
    Always,
}
