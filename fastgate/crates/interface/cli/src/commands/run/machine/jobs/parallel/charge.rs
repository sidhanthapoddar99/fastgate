//! Reconsider CPU funding when a peer releases work or a worker settles.

use super::{Batch, Driver, Failure, State, WorkerEvent, mpsc};
use fastgate_queue::lease::{CapacityEvents, LOOKS_AGAIN, Use};
use std::time::Instant;

pub(super) struct Charge {
    events: Option<CapacityEvents>,
    /// What the last look saw: how many leaves had settled, and whether the shared steps ran. Either
    /// changing ends a charge, so the demand is counted again.
    settled: Option<(usize, bool)>,
    /// The threads the queue still charged the run for at the last look, while they are more than its
    /// width. It never charges what the run holds beyond them, as the jobs of a build beside cases.
    over: Option<u32>,
    /// When it last looked for more threads.
    looked: Instant,
}

impl Charge {
    pub(super) fn new(
        driver: &Driver<'_, '_>,
        batch: &Batch,
        send: mpsc::Sender<WorkerEvent>,
    ) -> Self {
        let events = if follows_queue(driver) && driver.parallel_for(batch) {
            // A gate's memory is planned once, for all of its rungs.
            let more_memory = !is_gate(driver);
            driver
                .lease
                .capacity_events(driver.limits, more_memory, move || {
                    let _ = send.send(WorkerEvent::Capacity);
                })
        } else {
            None
        };
        Self {
            events,
            settled: None,
            over: None,
            looked: Instant::now(),
        }
    }

    /// The most threads that a run of `width` may get later.
    pub(super) fn most(&self, width: u32) -> u32 {
        let ceiling = self.events.as_ref().map(CapacityEvents::ceiling);
        ceiling.map_or(width, |ceiling| ceiling.max(width))
    }

    pub(super) fn update(
        &mut self,
        driver: &Driver<'_, '_>,
        batch: &mut Batch,
    ) -> Result<(), Failure> {
        let due = self.events.is_some() && self.looked.elapsed() >= LOOKS_AGAIN;
        let released = std::mem::take(&mut batch.capacity_changed) || due;
        let settled = (batch.results.len(), batch.preparing.is_some());
        let changed = released || self.settled != Some(settled);
        if !follows_queue(driver) || !changed && self.over.is_none() {
            return Ok(());
        }
        self.settled = Some(settled);
        let loaded = driver.work.loaded;
        let copies = |name: &str| loaded.copy_width(&loaded.config.runs[name]);
        let needed = demand(&loaded.config, batch, copies);
        if needed == 0 {
            return Ok(());
        }
        let lends = self.events.as_ref().is_some_and(CapacityEvents::lends);
        // What a run borrowed goes back when others come, so it must go on listening for them. The
        // rungs after a gate's tests use its grant, so a gate gives none of it back for good.
        let borrowed = self.events.as_ref().is_some_and(CapacityEvents::borrows)
            && batch.width > driver.lease.threads();
        if needed < batch.width && !is_gate(driver) && !borrowed {
            // The table gives up its slots before the run gives up the threads they stand for.
            let held = batch.suites.width(Some(needed)).map_err(super::fault)?;
            let kept = needed.max(held).min(batch.width);
            if kept != needed {
                batch.suites.width(Some(kept)).map_err(super::fault)?;
            }
            if kept < batch.width {
                driver.lease.narrow(kept)?;
                self.events = None;
                self.over = None;
                batch.width = kept;
            }
        } else if lends {
            self.borrow_or_return(driver, batch, needed, released)?;
        } else if released && let Some(events) = &self.events {
            self.looked = Instant::now();
            let before = driver.lease.runner_memory();
            batch.width = events.grow(driver.lease, batch.width, needed);
            widened(driver, batch, before)?;
            if batch.width >= events.ceiling() {
                self.events = None;
            }
        }
        Ok(())
    }

    /// Nothing more starts, because a target failed or the run was asked to stop. What a run
    /// borrowed goes back as its last targets end, not once all of them did. The run ends in any
    /// case, and a look that fails leaves its threads charged, so that is no fault of its own.
    pub(super) fn drain(&mut self, driver: &Driver<'_, '_>, batch: &mut Batch) {
        let released = std::mem::take(&mut batch.capacity_changed);
        let settled = (batch.results.len(), batch.preparing.is_some());
        let changed = released || self.settled != Some(settled);
        let lends = self.events.as_ref().is_some_and(CapacityEvents::lends);
        if lends && (changed || self.over.is_some()) {
            self.settled = Some(settled);
            let held = batch.suites.width(None).map_err(super::fault);
            let _ = held.and_then(|held| self.borrow_or_return(driver, batch, held, released));
        }
    }

    /// The width of a run that may borrow the reserve. What it no longer may use goes back to the
    /// queue as its targets end.
    fn borrow_or_return(
        &mut self,
        driver: &Driver<'_, '_>,
        batch: &mut Batch,
        wanted: u32,
        released: bool,
    ) -> Result<(), Failure> {
        let Some(events) = &self.events else {
            return Ok(());
        };
        let mut held = batch.suites.width(None).map_err(super::fault)?;
        let width = batch.width;
        if released || self.over.is_none_or(|last| held < last) {
            self.looked = Instant::now();
            let before = driver.lease.runner_memory();
            batch.width = events.adjust(driver.lease, Use { width, wanted }, |next| {
                batch.suites.width(Some(next)).map_err(super::fault)
            })?;
            held = widened(driver, batch, before)?;
        }
        self.over = still_charged(held, width.max(self.over.unwrap_or(0)), batch.width);
        Ok(())
    }

    /// The run's workers are gone. What a gate runs after its tests uses its grant, or what is
    /// left of it while another run has the rest.
    pub(super) fn finish(&self, driver: &Driver<'_, '_>, batch: &Batch) -> Result<(), Failure> {
        let Some(events) = self.events.as_ref().filter(|_| is_gate(driver)) else {
            return Ok(());
        };
        let grant = driver.lease.threads();
        let now = Use {
            width: batch.width.min(grant),
            wanted: grant,
        };
        events
            .adjust(driver.lease, now, |next| {
                batch.suites.width(Some(next)).map_err(super::fault)
            })
            .map(drop)
    }
}

/// The run's work may use its new width, and what the run got more than `before` of memory. The
/// threads its work uses now.
fn widened(driver: &Driver<'_, '_>, batch: &mut Batch, before: u64) -> Result<u32, Failure> {
    let more = driver.lease.runner_memory().saturating_sub(before);
    if let Some(allowance) = batch.allowance.as_mut().filter(|_| more > 0) {
        *allowance = allowance.raised(more, batch.width);
        batch.suites.raise(*allowance).map_err(super::fault)?;
    }
    batch.peak_width = batch.peak_width.max(batch.width);
    let width = Some(batch.width);
    batch.suites.width(width).map_err(super::fault)
}

/// The threads a run stays charged for when they are more than its `width`: those it holds, of the
/// `charged` ones.
fn still_charged(held: u32, charged: u32, width: u32) -> Option<u32> {
    Some(held.min(charged)).filter(|threads| *threads > width)
}

fn is_gate(driver: &Driver<'_, '_>) -> bool {
    super::super::super::is_gate(driver.lease)
}

/// Whether the run's width follows the queue. A gate's does only where the reserve is lent, in the
/// rung whose worker has a run of its own inside the gate's grant.
fn follows_queue(driver: &Driver<'_, '_>) -> bool {
    let lends = || driver.limits.lends && driver.lease.may_borrow();
    driver.owns_grant() && (!is_gate(driver) || lends())
}

/// A queued job can use its ceiling. An already running command keeps
/// exactly its initial width. A Rust target's cases can use every slot of the run. `copies` gives the
/// fixed copies that a target's resources have.
pub(super) fn demand(
    config: &fastgate_workspace::config::Config,
    batch: &Batch,
    copies: impl Fn(&str) -> u32,
) -> u32 {
    let mut pending = 0u32;
    let mut pool = false;
    let mut demand = 0u32;
    let mut taken = batch.turns.taken(batch.active.keys());
    for id in batch.graph.nodes() {
        let state = batch.graph.state(id);
        if matches!(state, Some(State::Ready | State::Submitted)) {
            let kind = &config.runs[id.run_name()].kind;
            // Each case of a Rust target takes its own slot, so the run keeps them all.
            pool |= super::super::super::is_rust(kind);
            let cases = super::order::cases(&batch.times, id);
            let copies = copies(id.run_name());
            let ceiling = fastgate_run::width::useful_width(kind, copies, cases);
            demand = demand.saturating_add(ceiling);
            if state == Some(State::Ready) {
                let starts = !batch.graph.waits(id) && batch.turns.take(id, &mut taken);
                pending = match starts {
                    true => pending.saturating_add(ceiling),
                    // It starts once another one ends, whose threads it then has.
                    false => pending.max(ceiling),
                };
            }
        }
    }
    if pool {
        return demand.max(batch.width);
    }
    if pending == 0 && batch.active.is_empty() {
        return 0;
    }
    // Includes stranded shares.
    batch.held().into_iter().fold(pending, u32::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::still_charged;

    /// Of a run that came down from 16 threads to 6, only an end that lowers the charge counts.
    #[test]
    fn what_a_build_holds_beyond_the_charge_is_no_reason_to_look_again() {
        assert_eq!(still_charged(24, 16, 6), Some(16));
        assert_eq!(
            still_charged(23, 16, 6),
            Some(16),
            "the queue has nothing to give back"
        );
        assert_eq!(still_charged(9, 16, 6), Some(9));
        assert_eq!(still_charged(14, 9, 6), Some(9), "the charge never rises");
        assert_eq!(still_charged(6, 9, 6), None);
        assert_eq!(still_charged(24, 16, 16), None);
    }
}
