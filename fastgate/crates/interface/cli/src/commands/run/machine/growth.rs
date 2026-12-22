//! The threads other runs free, for a run whose one target runs in this process. A run of several
//! targets has a coordinator that takes them; a run of one starts no second process for it.
//!
//! Only a Rust target can use a thread it gets late: each of its cases takes a slot of the run's
//! table, which gets a slot for each new thread. Every other runner reads its width once, as it
//! starts.

use super::{Folder, Reserved, Work, is_gate, is_rust};
use fastgate_lang_rust::builds::turn::Turns;
use fastgate_queue::Lease;
use fastgate_queue::lease::CapacityEvents;
use fastgate_run::machine::Allowance;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// How long a look at the queue that could not be taken waits before it is taken again.
const AGAIN: Duration = Duration::from_millis(50);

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
    /// Runs `targets`, the run's own work in the folder `run`, and tells it the most threads the run
    /// may get while it runs. A run that holds fewer threads than its one target could use takes
    /// more meanwhile, each time others free some. One that holds all it could use starts no thread
    /// and watches nothing.
    pub(in crate::commands::run) fn growing<T>(
        &self,
        work: &Work<'_>,
        run: &Folder,
        targets: impl FnOnce(u32) -> T,
    ) -> T {
        let Some((allowance, wanted)) = self.may_grow(work) else {
            return targets(self.width);
        };
        let (send, receive) = mpsc::channel();
        let wake = send.clone();
        let events = self.lease.capacity_events(&self.limits, move || {
            let _ = wake.send(Told::Capacity);
        });
        // The table opens with the threads the run has now. Without it the target makes its own and
        // says why that fails.
        let Some((events, turns)) = events.zip(Turns::open(run, allowance, self.width).ok()) else {
            return targets(self.width);
        };
        // What was free before the watch began wakes nobody, so the first look needs no event.
        let _ = send.send(Told::Capacity);
        let most = wanted.min(events.ceiling()).max(self.width);
        let grows = Grows {
            lease: &self.lease,
            events,
            turns,
            own: self.width,
            most,
        };
        std::thread::scope(|scope| {
            let ends = Ends(send);
            scope.spawn(move || grows.until_ended(&receive));
            let out = targets(most);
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
        if !own || !is_rust(kind) {
            return None;
        }
        let wanted = fastgate_run::width::leaf_width(kind);
        (wanted > self.width).then_some((self.allowance?, wanted))
    }
}

struct Grows<'a> {
    lease: &'a Lease,
    events: CapacityEvents,
    /// The run's table, whose slots the target's builds and cases take.
    turns: Turns,
    /// The threads the run started on.
    own: u32,
    /// The most it may get.
    most: u32,
}

impl Grows<'_> {
    /// Takes what is free at each word of `told` and gives it to the target, until the run ends or
    /// has all it could use.
    fn until_ended(self, told: &mpsc::Receiver<Told>) {
        let mut width = self.own;
        let mut missed = false;
        while width < self.most {
            let word = match missed {
                true => told.recv_timeout(AGAIN),
                false => told.recv().map_err(RecvTimeoutError::from),
            };
            match word {
                Ok(Told::Capacity) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Told::Ended) | Err(RecvTimeoutError::Disconnected) => return,
            }
            // A launch record that cannot be read now only keeps the run on the width it has.
            let grown = self.events.grow(self.lease, width, self.most);
            missed = matches!(grown, Ok(None));
            if let Ok(Some(next)) = grown
                && next > width
            {
                width = next;
                // A table that cannot be written stops the run at its next launch.
                let _ = self.turns.width(Some(width));
            }
        }
    }
}
