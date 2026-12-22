//! The threads other runs free, for a run whose one target runs in this process. A run of several
//! targets has a coordinator that takes them; a run of one starts no second process for it.
//!
//! Only a Rust target can use a thread it gets late: its cases run on test slots, and the new
//! threads are lent as slots of the run. Every other runner reads its width once, as it starts.

use super::jobs::{Spare, borrows_slots};
use super::{Folder, Reserved, Work, is_gate};
use fastgate_lang_rust::jobs::CASE_BYTES;
use fastgate_queue::Lease;
use fastgate_queue::lease::CapacityEvents;
use fastgate_run::machine::Allowance;
use std::sync::mpsc;

/// Ends the thread that grows the run, however its targets end.
struct Ends(mpsc::Sender<Told>);

enum Told {
    /// Another run started, ended or changed what it holds.
    Capacity,
    /// The run's targets ended.
    Ended,
}

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.send(Told::Ended);
    }
}

impl Reserved {
    /// Runs `targets`, the run's own work in the folder `run`. A run that holds fewer threads than
    /// its one target could use takes more meanwhile, each time others free some. One that holds
    /// all it could use starts no thread and watches nothing.
    pub(in crate::commands::run) fn growing<T>(
        &self,
        work: &Work<'_>,
        run: &Folder,
        targets: impl FnOnce() -> T,
    ) -> T {
        let Some((allowance, wanted)) = self.may_grow(work) else {
            return targets();
        };
        let (send, receive) = mpsc::channel();
        let wake = send.clone();
        let events = self.lease.capacity_events(&self.limits, move || {
            let _ = wake.send(Told::Capacity);
        });
        let Some(events) = events else {
            return targets();
        };
        // What was free before the watch began wakes nobody, so the first look needs no event.
        let _ = send.send(Told::Capacity);
        let grows = Grows {
            lease: &self.lease,
            events,
            allowance,
            own: self.width,
            wanted,
        };
        std::thread::scope(|scope| {
            let ends = Ends(send);
            // Without a thread for it the run only keeps the width it has.
            let _ = std::thread::Builder::new()
                .name("fastgate growth".into())
                .spawn_scoped(scope, move || {
                    grows.until_ended(&receive, Spare::new(run.clone()));
                });
            let out = targets();
            drop(ends);
            out
        })
    }

    /// The memory the run's cases share and the threads its target could use, when the run holds a
    /// grant of its own and its one target can take a thread while it runs.
    fn may_grow(&self, work: &Work<'_>) -> Option<(Allowance, u32)> {
        let [target] = work.picked.targets.as_slice() else {
            return None;
        };
        let kind = &work.loaded.config.runs[target].kind;
        let own = self.lease.run().as_str() == work.run_id && !is_gate(&self.lease);
        (own && borrows_slots(kind))
            .then_some(self.allowance?)
            .map(|allowance| (allowance, fastgate_run::width::leaf_width(kind)))
    }
}

struct Grows<'a> {
    lease: &'a Lease,
    events: CapacityEvents,
    allowance: Allowance,
    /// The threads the target itself was started on.
    own: u32,
    wanted: u32,
}

impl Grows<'_> {
    /// Takes what is free at each word of `told` and lends it to the target, until the run ends.
    fn until_ended(self, told: &mpsc::Receiver<Told>, mut spare: Spare) {
        let mut width = self.own;
        while let Ok(Told::Capacity) = told.recv() {
            // A queue that cannot be read now only keeps the run on the width it has.
            if let Ok(grown) = self.events.grow(self.lease, width, self.wanted) {
                width = grown;
            }
            spare.lend(self.allowance.width(width, CASE_BYTES), [self.own]);
        }
    }
}
