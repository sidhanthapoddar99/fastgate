//! The threads other runs free, for a run whose one target runs in this process. A run of several
//! targets has a coordinator that takes them; a run of one starts no second process for it.
//!
//! Only a Rust target can use a thread it gets late: its cases run on test slots, and the new
//! threads are lent as slots of the run. Every other runner reads its width once, as it starts. On a
//! machine that lends its reserve the run borrows threads in the same way, and gives them back when
//! another run comes.

use super::jobs::{Spare, borrows_slots};
use super::{Folder, Reserved, Work, is_gate};
use fastgate_diag::Diagnostic;
use fastgate_lang_rust::builds::turn::Turns;
use fastgate_lang_rust::jobs::CASE_BYTES;
use fastgate_queue::Lease;
use fastgate_queue::lease::{CapacityEvents, LOOKS_AGAIN, Use};
use fastgate_run::machine::Allowance;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// How often a run looks whether a case has ended that still runs on a thread it took back.
const GIVES_BACK: Duration = Duration::from_millis(50);

/// Ends the thread that grows the run, however its targets end. The run's result waits for that
/// thread, so the flag ends a look that is under way, and the word wakes a thread that waits.
struct Ends<'a> {
    told: mpsc::Sender<Told>,
    ended: &'a AtomicBool,
}

enum Told {
    /// Another run started, ended or changed what it holds.
    Capacity,
    /// The run's targets ended.
    Ended,
}

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        let _ = self.told.send(Told::Ended);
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
        let events = self.lease.capacity_events(&self.limits, true, move || {
            let _ = wake.send(Told::Capacity);
        });
        // The table is made before the target asks it, so both see the same one.
        let turns = Turns::open(run, allowance);
        let (Some(events), Ok(turns)) = (events, turns) else {
            return targets();
        };
        // What was free before the watch began wakes nobody, so the first look needs no event.
        let _ = send.send(Told::Capacity);
        let grows = Grows {
            lease: &self.lease,
            events,
            turns,
            allowance,
            own: self.width,
            wanted,
        };
        let ended = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            let ends = Ends { told: send, ended };
            // Without a thread for it the run only keeps the width it has.
            let _ = std::thread::Builder::new()
                .name("fastgate growth".into())
                .spawn_scoped(scope, move || {
                    grows.until_ended(&receive, ended, Spare::new(run.clone()));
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
    turns: Turns,
    allowance: Allowance,
    /// The threads the target itself was started on.
    own: u32,
    wanted: u32,
}

impl Grows<'_> {
    /// Takes what is free at each word of `told` and lends it to the target, until the run ends.
    /// The target gives back what `spare` lent it once that is dropped, so it lives as long.
    fn until_ended(self, told: &mpsc::Receiver<Told>, ended: &AtomicBool, mut spare: Spare) {
        let (mut width, mut allowance) = (self.own, self.allowance);
        let most = self.wanted.min(self.events.ceiling());
        let lends = self.events.lends();
        let runs = || !ended.load(Ordering::Acquire);
        while next(told, ended, lends || width < most, lends.then_some(&spare)) {
            let before = self.lease.runner_memory();
            width = match lends {
                true => self.borrow_or_return(width, &mut spare),
                false => self
                    .events
                    .grow_while(self.lease, width, self.wanted, &runs),
            };
            let more = self.lease.runner_memory().saturating_sub(before);
            let raised = allowance.raised(more, width);
            if more > 0 && self.turns.raise(raised).is_ok() {
                allowance = raised;
            }
            spare.lend(allowance.width(width, CASE_BYTES), [self.own]);
        }
    }

    /// The width of a run that may borrow the reserve. The target keeps the threads it started on.
    /// The others go back to the queue as the cases on them end.
    fn borrow_or_return(&self, width: u32, spare: &mut Spare) -> u32 {
        let wanted = self.wanted;
        let settle = |next| {
            if next < width {
                spare.recall();
            }
            let held = self.own + spare.threads() + spare.orphaned();
            Ok::<_, Box<Diagnostic>>(held)
        };
        let next = self
            .events
            .adjust(self.lease, Use { width, wanted }, settle);
        next.unwrap_or(width)
    }
}

/// Waits until it is worth another look, or gives `false` once the run's targets `ended`: a change
/// that was told before their end and not looked at yet gets no look. A run that `looks` does so
/// without a word too, and one that `gives` threads back does as soon as a case on one ended.
fn next(
    told: &mpsc::Receiver<Told>,
    ended: &AtomicBool,
    looks: bool,
    gives: Option<&Spare>,
) -> bool {
    let busy = || gives.map_or(0, Spare::orphaned);
    let before = busy();
    loop {
        let word = match looks {
            false => told.recv().map_err(RecvTimeoutError::from),
            true if before > 0 => told.recv_timeout(GIVES_BACK),
            true => told.recv_timeout(LOOKS_AGAIN),
        };
        if ended.load(Ordering::Acquire) {
            return false;
        }
        match word {
            Ok(Told::Capacity) => return true,
            // The same cases still run on the threads that were taken back.
            Err(RecvTimeoutError::Timeout) if before > 0 && busy() == before => {}
            Err(RecvTimeoutError::Timeout) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_told_before_the_end_and_not_looked_at_yet_gets_no_look() {
        let (told, receive) = mpsc::channel();
        let ended = &AtomicBool::new(false);
        let ends = Ends {
            told: told.clone(),
            ended,
        };
        told.send(Told::Capacity).unwrap();
        assert!(next(&receive, ended, true, None));
        told.send(Told::Capacity).unwrap();
        drop(ends);
        assert!(!next(&receive, ended, true, None));
    }
}
