//! Reconsider CPU funding when a peer releases work or a worker settles.

use super::{Batch, Driver, Failure, State, WorkerEvent, mpsc};
use fastgate_queue::lease::CapacityEvents;

pub(super) struct Charge {
    events: Option<CapacityEvents>,
    /// What the last look saw: how many leaves had settled, and whether the shared steps ran. Either
    /// changing ends a charge, so the demand is counted again.
    settled: Option<(usize, bool)>,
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
        }
    }

    pub(super) fn update(
        &mut self,
        driver: &Driver<'_, '_>,
        batch: &mut Batch,
    ) -> Result<(), Failure> {
        let released = std::mem::take(&mut batch.capacity_changed);
        let settled = (batch.results.len(), batch.preparing.is_some());
        if !owns_grant(driver) || !released && self.settled == Some(settled) {
            return Ok(());
        }
        self.settled = Some(settled);
        let needed = demand(&driver.work.loaded.config, batch);
        if needed == 0 {
            return Ok(());
        }
        if needed < batch.width {
            // The table gives up its slots before the run gives up the threads they stand for.
            let needed = batch.suites.width(needed).map_err(super::fault)?;
            if needed < batch.width {
                driver.lease.narrow(needed)?;
                self.events = None;
                batch.width = needed;
            }
        } else if released && let Some(events) = &self.events {
            batch.width = events.grow(driver.lease, batch.width, needed)?;
            batch.peak_width = batch.peak_width.max(batch.width);
            batch.suites.width(batch.width).map_err(super::fault)?;
            if batch.width >= events.ceiling() {
                self.events = None;
            }
        }
        Ok(())
    }
}

fn owns_grant(driver: &Driver<'_, '_>) -> bool {
    driver.ctx.run_worker.is_some()
        && driver.lease.run().as_str() == driver.work.run_id
        && !super::super::super::is_gate(driver.lease)
}

/// A queued job can use its ceiling. An already running command keeps
/// exactly its initial width. A Rust target's cases can use every slot of the run.
pub(super) fn demand(config: &fastgate_workspace::config::Config, batch: &Batch) -> u32 {
    let mut pending = 0u32;
    let mut pool = false;
    let mut demand = 0u32;
    for id in batch.graph.nodes() {
        let state = batch.graph.state(id);
        if matches!(state, Some(State::Ready | State::Submitted)) {
            let kind = &config.runs[id.run_name()].kind;
            // Each case of a Rust target takes its own slot, so the run keeps them all.
            pool |= super::super::super::is_rust(kind);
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
    // Includes stranded shares.
    batch.held().into_iter().fold(pending, u32::saturating_add)
}
