//! Reconsider CPU funding when a peer releases work or a worker settles.

use super::{Batch, Driver, Failure, State, WorkerEvent, mpsc};
use fastgate_queue::lease::{CapacityEvents, LOOKS_AGAIN, Use};
use std::time::Instant;

pub(super) struct Charge {
    events: Option<CapacityEvents>,
    /// What the last look saw: how many leaves had settled, and whether the shared steps ran. Either
    /// changing ends a charge, so the demand is counted again.
    settled: Option<(usize, bool)>,
    /// The threads the run still held at the last look, while they are more than its width.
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
        let events = if owns_grant(driver) && driver.parallel_for(batch) {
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

    pub(super) fn update(
        &mut self,
        driver: &Driver<'_, '_>,
        batch: &mut Batch,
    ) -> Result<(), Failure> {
        let due = self.events.is_some() && self.looked.elapsed() >= LOOKS_AGAIN;
        let released = std::mem::take(&mut batch.capacity_changed) || due;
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
        let lends = self.events.as_ref().is_some_and(CapacityEvents::lends);
        // What a run borrowed goes back when others come, so it must go on listening for them. The
        // rungs after a gate's tests use its grant, so a gate gives none of it back for good.
        let borrowed = self.events.as_ref().is_some_and(CapacityEvents::borrows)
            && batch.width > driver.lease.threads();
        if needed < batch.width && !is_gate(driver) && !borrowed {
            driver.lease.narrow(needed)?;
            self.events = None;
            self.over = None;
            batch.width = needed;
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
            let _ = batch
                .in_use(None)
                .and_then(|held| self.borrow_or_return(driver, batch, held, released));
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
        let mut held = batch.in_use(None)?;
        let width = batch.width;
        if released || self.over.is_none_or(|last| held < last) {
            self.looked = Instant::now();
            let before = driver.lease.runner_memory();
            batch.width = events.adjust(driver.lease, Use { width, wanted }, |next| {
                if next < width {
                    batch.spare.recall();
                }
                held = batch.in_use(Some(next))?;
                Ok::<_, Failure>(held)
            })?;
            widened(driver, batch, before)?;
        }
        self.over = (held > batch.width).then_some(held);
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
            .adjust(driver.lease, now, |next| batch.in_use(Some(next)))
            .map(drop)
    }
}

/// The run's work may use its new width, and what the run got more than `before` of memory.
fn widened(driver: &Driver<'_, '_>, batch: &mut Batch, before: u64) -> Result<(), Failure> {
    let more = driver.lease.runner_memory().saturating_sub(before);
    if let Some(allowance) = batch.allowance.as_mut().filter(|_| more > 0) {
        *allowance = allowance.raised(more, batch.width);
        batch.suites.raise(*allowance).map_err(super::fault)?;
    }
    batch.peak_width = batch.peak_width.max(batch.width);
    Ok(())
}

fn is_gate(driver: &Driver<'_, '_>) -> bool {
    super::super::super::is_gate(driver.lease)
}

/// Whether the run's width follows the queue. A gate's does only in the rung that may borrow the
/// reserve, whose worker has a run of its own inside the gate's grant. Another run inside an
/// enclosing grant leaves that grant alone.
fn owns_grant(driver: &Driver<'_, '_>) -> bool {
    let borrows = match &driver.ctx.run_worker {
        Some(crate::frame::WorkerPlan::Run { borrows, .. }) => *borrows,
        Some(_) => false,
        None => return false,
    };
    match is_gate(driver) {
        true => driver.limits.lends && borrows && driver.lease.may_borrow(),
        false => driver.lease.run().as_str() == driver.work.run_id,
    }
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
