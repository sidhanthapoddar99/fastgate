//! Return CPU only when the remaining work can never make use of it.

use super::{Batch, Driver, Failure, RunKind, State};

pub(super) struct Charge {
    width: u32,
    settled: Option<usize>,
}

impl Charge {
    pub(super) fn new(width: u32) -> Self {
        Self {
            width,
            settled: None,
        }
    }

    pub(super) fn update(&mut self, driver: &Driver<'_, '_>, batch: &Batch) -> Result<(), Failure> {
        if self.settled == Some(batch.results.len())
            || driver.ctx.run_worker.is_none()
            || driver.lease.run().as_str() != driver.work.run_id
            || super::super::super::is_gate(driver.lease)
        {
            return Ok(());
        }
        self.settled = Some(batch.results.len());
        let mut pending = 0u32;
        for id in batch.graph.nodes() {
            let state = batch.graph.state(id);
            if !matches!(state, Some(State::Ready | State::Submitted)) {
                continue;
            }
            let kind = &driver.work.loaded.config.runs[id.run_name()].kind;
            // Even a capped Rust target can lend spare slots to another worker.
            if matches!(kind, RunKind::Rust(_)) {
                return Ok(());
            }
            if state == Some(State::Ready) {
                pending = pending.saturating_add(fastgate_run::width::leaf_width(kind).1);
                if pending >= self.width {
                    return Ok(());
                }
            }
        }
        if pending == 0 && batch.active.is_empty() {
            return Ok(());
        }
        // Includes stranded and pooled shares, and slots still occupied after a worker died.
        let needed = batch.held().into_iter().fold(pending, u32::saturating_add);
        if needed < self.width {
            driver.lease.narrow(needed)?;
            self.width = needed;
        }
        Ok(())
    }
}
