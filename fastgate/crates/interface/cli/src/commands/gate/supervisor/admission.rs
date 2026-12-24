//! The queue's grant for a gate, and what the gate teaches the next one.

use super::Coordinator;
use crate::commands::gate::{TARGET, report::Report};
use crate::frame::spec::Failure;
use fastgate_queue::{
    Lease,
    history::{MeasuredRun, WorkloadHistory},
    launch::{Interrupt, StartWait},
};
use fastgate_schedule::{Request, Wait};
use std::time::Duration;

impl Coordinator<'_, '_> {
    /// The grant of the queue, and whether the gate had to wait for its turn. `None` when it was
    /// stopped meanwhile.
    pub(super) fn admit(
        &self,
        request: Request,
        timeout: Duration,
        interrupt: &Interrupt,
    ) -> Result<Option<(Lease, bool)>, Failure> {
        let _admitting = fastgate_base::trace::span("queue_admission");
        let (id, mut waited) = (request.run.clone(), false);
        let admitted = self.queue.admit_observed(
            request,
            Wait::Until(StartWait::deadline_after(timeout)?),
            interrupt,
            &mut |verdict| {
                waited = true;
                self.ctx
                    .admission
                    .observe_in(&self.queue, &id, TARGET, verdict);
            },
        );
        if interrupt.requested() {
            return Ok(None);
        }
        Ok(Some((admitted?, waited)))
    }
}

/// Whether the grant that a gate holds is enough for what it asks for now.
pub(super) fn covers(held: &Lease, request: &Request) -> bool {
    let (ticket, ask) = (&held.record().ticket, &request.ask);
    ask.memory <= held.memory()
        && ask.threads_min <= held.threads()
        && (&ask.slots, &ask.shared_memory) == (&ticket.ask.slots, &ticket.ask.shared_memory)
        && (request.cap, request.checkout_cap) == (ticket.cap, ticket.checkout_cap)
}

/// What a gate that may borrow threads teaches the next one with the same tests.
pub(super) struct Learns {
    pub(super) history: WorkloadHistory,
    /// The targets that no stored pass answered before the gate asked the queue.
    pub(super) targets: Vec<String>,
}

impl Learns {
    /// Records a stop at the gate's own cap, or a green gate that settled, cleaned up and ran all of these targets fresh.
    /// A history that cannot be written leaves the next gate at its usual width.
    pub(super) fn record(
        self,
        lease: &Lease,
        stopped: bool,
        green: Option<MeasuredRun>,
        report: &Report,
    ) {
        if stopped {
            // Only a gate that may borrow learns.
            let _ = self.history.record_runner_stop(lease, true);
        } else if let Some(sample) = green
            && report.ran_fresh(&self.targets)
        {
            let sample = sample.without_loan(lease);
            let _ = self.history.record_whole(sample, lease.held_threads());
        }
    }
}
