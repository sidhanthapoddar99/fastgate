//! Reconsider CPU funding when a peer releases work or a worker settles.

use super::{Batch, Driver, Failure, JobId, State, WorkerEvent, mpsc};
use fastgate_queue::lease::{CapacityEvents, Use};
use std::time::Instant;

pub(super) struct Charge {
    events: Option<CapacityEvents>,
    /// What the last look saw: how many leaves had settled, whether recipes were running,
    /// and how often a running suite had got more or fewer. Each change can end a charge, so the
    /// demand is counted again.
    settled: Option<(usize, bool, usize)>,
    /// The threads the queue still charged the run for at the last look, while they are more than its
    /// width. It never charges what the run holds beyond them, as the jobs of a build beside cases.
    over: Option<u32>,
    /// When it last looked for more threads.
    looked: Instant,
    /// Demand at the previous dispatch. A newly ready command reads its width only once.
    ready: u32,
}

impl Charge {
    pub(super) fn new(driver: &Driver<'_, '_>, send: mpsc::Sender<WorkerEvent>) -> Self {
        let events = if follows_queue(driver) && driver.parallel {
            let limits = driver.growth_limits();
            driver.lease.capacity_events(&limits, true, move || {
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
            ready: 0,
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
        ready: &[JobId],
    ) -> Result<(), Failure> {
        let due = self
            .events
            .as_ref()
            .is_some_and(|e| self.looked.elapsed() >= e.recheck_after());
        let released = std::mem::take(&mut batch.capacity_changed) || due;
        let settled = settled(batch);
        let config = &driver.work.loaded.config;
        let available = self.events.as_ref().map_or(0, |_| {
            ready.iter().fold(0u32, |total, id| {
                total.saturating_add(ceiling(config, batch, id))
            })
        });
        let newly_ready = available > self.ready;
        self.ready = available;
        let changed = released || newly_ready || self.settled != Some(settled);
        if !follows_queue(driver) || !changed && self.over.is_none() {
            return Ok(());
        }
        self.settled = Some(settled);
        if let Some(events) = &self.events {
            events.checks_wait(waits(batch, ready));
        }
        let needed = demand(config, batch);
        if needed == 0 {
            return Ok(());
        }
        let lends = self
            .events
            .as_ref()
            .is_some_and(CapacityEvents::watches_width);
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
        } else if self.events.is_some() && (lends || released || newly_ready) {
            let wanted = runnable(config, batch, available).min(needed);
            if lends || wanted > batch.width || released {
                self.adjust(driver, batch, wanted, released || newly_ready)?;
            }
        }
        Ok(())
    }

    /// Nothing more starts, because a target failed or the run was asked to stop. What a run
    /// borrowed goes back as its last targets end, not once all of them did. The run ends in any
    /// case, and a look that fails leaves its threads charged, so that is no fault of its own.
    pub(super) fn drain(&mut self, driver: &Driver<'_, '_>, batch: &mut Batch) {
        let released = std::mem::take(&mut batch.capacity_changed);
        let settled = settled(batch);
        let changed = released || self.settled != Some(settled);
        let lends = self
            .events
            .as_ref()
            .is_some_and(CapacityEvents::watches_width);
        if lends && (changed || self.over.is_some()) {
            self.settled = Some(settled);
            let held = batch.suites.width(None).map_err(super::fault);
            let _ = held.and_then(|held| self.adjust(driver, batch, held, released));
        }
    }

    /// The width of the run from now on, of which its work could use `wanted` threads. What it
    /// borrowed and no longer may use goes back to the queue as its targets end.
    fn adjust(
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
            let mut allowance = batch.allowance()?;
            let adjusted = events.adjust_table(
                driver.lease,
                wanted,
                &|| true,
                batch.suites.opened().map_err(super::fault)?,
                &mut batch.width,
                &mut allowance,
            );
            batch.allowance = Some(allowance);
            batch.peak_width = batch.peak_width.max(batch.width);
            held = adjusted?;
        }
        if events.watches_width() {
            self.over = still_charged(held, width.max(self.over.unwrap_or(0)), batch.width);
        } else if batch.width >= events.ceiling() {
            // It borrowed nothing, so it has nothing to give back and need not listen any longer.
            self.events = None;
        }
        Ok(())
    }

    /// The run's workers are gone. What a gate runs after its tests keeps the growth it took
    /// within the usual budget, and gives back only what it borrowed of the reserve.
    pub(super) fn finish(&self, driver: &Driver<'_, '_>, batch: &Batch) -> Result<(), Failure> {
        let Some(events) = self
            .events
            .as_ref()
            .filter(|events| is_gate(driver) && events.lends())
        else {
            return Ok(());
        };
        let usual = events.usual();
        let kept = batch.width.min(usual);
        let now = Use {
            width: kept,
            wanted: kept.max(driver.lease.threads().min(usual)),
        };
        events
            .adjust(driver.lease, now, |next| {
                batch.suites.width(Some(next)).map_err(super::fault)
            })
            .map(drop)
    }
}

/// The threads a run stays charged for when they are more than its `width`: those it holds, of the
/// `charged` ones.
fn still_charged(held: u32, charged: u32, width: u32) -> Option<u32> {
    Some(held.min(charged)).filter(|threads| *threads > width)
}

fn is_gate(driver: &Driver<'_, '_>) -> bool {
    super::super::super::is_gate(driver.lease)
}

/// What says that the demand has to be counted again, as [`Charge::settled`] keeps it.
fn settled(batch: &Batch) -> (usize, bool, usize) {
    let (leaves, recipes) = (batch.results.len(), batch.recipes.cooking());
    (leaves, recipes, batch.suites.moves())
}

/// Whether the run's width follows the queue: every run or gate rung that owns its grant.
fn follows_queue(driver: &Driver<'_, '_>) -> bool {
    driver.owns_grant()
}

/// Whether one of the `ready` checks could start at once if it had a thread. One whose build folder
/// another check uses could not.
fn waits(batch: &Batch, ready: &[JobId]) -> bool {
    let taken = batch.turns.taken(batch.active.keys());
    ready.iter().any(|id| batch.turns.free(id, &taken))
}

/// What can use more threads now. A fixed suite keeps just its slots. A running pool
/// can have a backlog beyond the one launch visible in the table, so keep its ceiling.
pub(super) fn runnable(
    config: &fastgate_workspace::config::Config,
    batch: &Batch,
    ready: u32,
) -> u32 {
    let wishes = batch.suites.wishes();
    let rust = |id: &JobId| super::super::super::is_rust(&config.runs[id.run_name()].kind);
    if batch.active.keys().any(rust)
        && let Some(table) = batch.suites.table()
    {
        match table.quiet_width() {
            Ok(Some(held)) => return held.saturating_add(ready),
            Err(_) => return batch.width,
            Ok(None) => {}
        }
    }
    let mut wanted = ready.saturating_add(batch.suites.held());
    for (id, run) in &batch.active {
        if rust(id) || wishes {
            let held = batch.suites.slots(run.as_str());
            wanted = wanted.saturating_add(ceiling(config, batch, id).saturating_sub(held));
        }
    }
    wanted
}

fn ceiling(config: &fastgate_workspace::config::Config, batch: &Batch, id: &JobId) -> u32 {
    let cases = super::order::cases(batch, id);
    fastgate_run::width::useful_width(&config.runs[id.run_name()].kind, cases)
}

/// The width we must retain the ability to reach. Narrowing permanently gives
/// threads back, even those a blocked successor will need later.
/// A queued job can use its ceiling. An already running command keeps
/// exactly its initial width. A Rust target's cases can use every slot of the run, and so can a suite
/// that has work for one more process.
pub(super) fn demand(config: &fastgate_workspace::config::Config, batch: &Batch) -> u32 {
    let mut pending = 0u32;
    let mut pool = false;
    let mut demand = 0u32;
    // Successors can become ready together. Conflicting build folders, in
    // contrast, still take turns even after every predecessor has finished.
    let mut taken = batch.turns.taken(batch.active.keys());
    for id in batch.graph.nodes() {
        let state = batch.graph.state(id);
        if matches!(state, Some(State::Ready | State::Submitted)) {
            let kind = &config.runs[id.run_name()].kind;
            // Each case of a Rust target takes its own slot, so the run keeps them all.
            pool |= super::super::super::is_rust(kind);
            let ceiling = ceiling(config, batch, id);
            demand = demand.saturating_add(ceiling);
            if state == Some(State::Ready) {
                pending = if batch.turns.take(id, &mut taken) {
                    pending.saturating_add(ceiling)
                } else {
                    pending.max(ceiling)
                };
            }
        }
    }
    if pool || batch.suites.wishes() {
        return demand.max(batch.width);
    }
    if pending == 0 && batch.active.is_empty() {
        return 0;
    }
    pending.saturating_add(batch.suites.held())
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
