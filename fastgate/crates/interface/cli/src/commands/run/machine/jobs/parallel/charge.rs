//! Reconsider CPU funding when a peer releases work or a worker settles.

use super::{Batch, Driver, Failure, State, WorkerEvent, mpsc};
use fastgate_queue::lease::{CapacityEvents, Use};

pub(super) struct Charge {
    events: Option<CapacityEvents>,
    /// What the last look saw: how many leaves had settled, and whether the shared steps ran. Either
    /// changing ends a charge, so the demand is counted again.
    settled: Option<(usize, bool)>,
    /// The threads the run still held at the last look, while they are more than its width.
    over: Option<u32>,
}

impl Charge {
    pub(super) fn new(
        driver: &Driver<'_, '_>,
        batch: &Batch,
        send: mpsc::Sender<WorkerEvent>,
    ) -> Self {
        let events = if owns_grant(driver) && driver.parallel_for(batch) {
            driver.lease.capacity_events(driver.limits, move || {
                let _ = send.send(WorkerEvent::Capacity);
            })
        } else {
            None
        };
        Self {
            events,
            settled: None,
            over: None,
        }
    }

    pub(super) fn update(
        &mut self,
        driver: &Driver<'_, '_>,
        batch: &mut Batch,
    ) -> Result<(), Failure> {
        let released = std::mem::take(&mut batch.capacity_changed);
        let settled = (batch.results.len(), batch.preparing.is_some());
        let changed = released || self.settled != Some(settled);
        if !owns_grant(driver) || !changed && self.over.is_none() {
            return Ok(());
        }
        self.settled = Some(settled);
        let needed = demand(&driver.work.loaded.config, batch);
        if needed == 0 {
            return Ok(());
        }
        // The rungs after a gate's tests use its whole grant, so it gives none of it back for good.
        if needed < batch.width && !is_gate(driver) {
            driver.lease.narrow(needed)?;
            self.events = None;
            batch.width = needed;
        } else if self.events.as_ref().is_some_and(CapacityEvents::lends) {
            self.borrow_or_return(driver, batch, needed, released)?;
        } else if released && let Some(events) = &self.events {
            batch.width = events.grow(driver.lease, batch.width, needed)?;
            batch.peak_width = batch.peak_width.max(batch.width);
            if batch.width >= events.ceiling() {
                self.events = None;
            }
        }
        Ok(())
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
        let held = batch.in_use()?;
        let before = batch.width;
        let comes_down = self.over.is_none_or(|last| held < last);
        if released || before < events.ceiling() && comes_down {
            let now = Use {
                width: before,
                held,
                wanted,
            };
            batch.width = events.adjust(driver.lease, now)?;
            batch.peak_width = batch.peak_width.max(batch.width);
        }
        if batch.width < before {
            batch.spare.recall();
        }
        self.over = (held > batch.width).then_some(held);
        Ok(())
    }

    /// The run's tests ended. What a gate runs after them uses its grant, no more and no less.
    pub(super) fn finish(&self, driver: &Driver<'_, '_>) -> Result<(), Failure> {
        match &self.events {
            Some(events) if events.lends() && is_gate(driver) => {
                Ok(events.back_to_grant(driver.lease)?)
            }
            _ => Ok(()),
        }
    }
}

fn is_gate(driver: &Driver<'_, '_>) -> bool {
    super::super::super::is_gate(driver.lease)
}

/// Whether the run's width follows the queue. A gate's does only while it may borrow the reserve.
fn owns_grant(driver: &Driver<'_, '_>) -> bool {
    driver.ctx.run_worker.is_some()
        && driver.lease.run().as_str() == driver.work.run_id
        && (driver.limits.lends || !is_gate(driver))
}

/// A queued job can use its ceiling. An already running command keeps
/// exactly its initial width. The case pool can still use spare slots.
pub(super) fn demand(config: &fastgate_workspace::config::Config, batch: &Batch) -> u32 {
    let mut pending = 0u32;
    let mut pool = false;
    let mut demand = 0u32;
    for id in batch.graph.nodes() {
        let state = batch.graph.state(id);
        if matches!(state, Some(State::Ready | State::Submitted)) {
            let kind = &config.runs[id.run_name()].kind;
            // The first pass runs before submission. A ready pool can still
            // lend its funded slots even when this leaf has its own cap.
            pool |= super::borrows_slots(kind);
            let ceiling = fastgate_run::width::leaf_width(kind);
            demand = demand.saturating_add(ceiling);
            if state == Some(State::Ready) {
                pending = pending.saturating_add(ceiling);
            }
        }
    }
    if pool {
        return demand.max(batch.width);
    }
    if pending == 0 && batch.active.is_empty() {
        return 0;
    }
    // Includes stranded and pooled shares, and slots occupied after a worker died.
    batch.held().into_iter().fold(pending, u32::saturating_add)
}
