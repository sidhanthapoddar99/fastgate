//! The queue's grant for a gate, and what the gate teaches the next one.

use super::Coordinator;
use crate::commands::gate::{TARGET, report::Report};
use crate::commands::run::{Raise, after_stop};
use crate::frame::spec::Failure;
use fastgate_base::format::bytes;
use fastgate_diag::Diagnostic;
use fastgate_queue::{
    Ended, Finished, Lease, Queue,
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

/// What a gate teaches the next one with the same tests, and the one that runs in its place.
pub(super) struct Learns<'a> {
    pub(super) queue: &'a Queue,
    /// What it asked the queue, and how long it could wait in all.
    pub(super) asked: (Request, Duration),
    pub(super) history: Option<WorkloadHistory>,
    /// The targets that no stored pass answered before the gate asked the queue.
    pub(super) targets: Vec<String>,
    /// The gate in whose place this one runs.
    pub(super) before: Option<Stopped>,
}

/// A gate that was stopped at its own memory limit, for the one that runs in its place.
pub(super) struct Stopped {
    pub(super) raise: Raise,
    history: Option<WorkloadHistory>,
}

/// How a gate was stopped at its own memory limit.
pub(super) struct Stop {
    why: String,
    had: u64,
    /// What this stop means for the next gate, or what else there is to do.
    next: Option<String>,
    /// Whether the limits of the gate leave room for more, so another try is worth it.
    more: bool,
    /// `None` when no other gate runs in its place.
    pub(super) again: Option<Stopped>,
}

impl Learns<'_> {
    /// Records a stop at the gate's own limit, and settles whether it asks once more. It does so
    /// once, and not when it had about the most that its limits allow.
    pub(super) fn stop(&mut self, lease: &Lease, finished: &Finished) -> Option<Stop> {
        let Ended::Retired(why) = &finished.ended else {
            return None;
        };
        if !finished.stopped_at_cap() {
            return None;
        }
        let (asked, timeout) = &self.asked;
        let raise = Raise::after(self.queue, asked, lease);
        let asked = (asked, *timeout);
        let next = after_stop(self.queue, asked, self.history.as_ref(), finished, lease);
        Some(Stop {
            why: why.clone(),
            had: lease.most_memory(),
            next,
            more: raise.is_some(),
            again: raise
                .filter(|_| self.before.is_none())
                .map(|raise| Stopped {
                    raise,
                    history: self.history.take(),
                }),
        })
    }

    /// Records a green gate that settled and cleaned up. Only one that ran all of these targets
    /// fresh says what they need. A history that cannot be written changes nothing for this gate.
    pub(super) fn green(self, lease: &Lease, sample: MeasuredRun, report: &Report) {
        let sample = sample.without_loan(lease);
        if let Some(history) = self.history
            && report.ran_fresh(&self.targets)
        {
            let _ = history.record_whole(sample.clone(), lease.held_threads());
        }
        // The stopped gate had passed some of its targets, so its tests were others than these.
        if let Some(history) = self.before.and_then(|before| before.history) {
            let _ = history.record_past_stop(sample);
        }
    }
}

impl Stopped {
    /// The line that says so in the report of the gate that runs in its place.
    pub(super) fn said(&self) -> Diagnostic {
        let Raise { had, least } = self.raise;
        Diagnostic::warning(
            &fastgate_diag::codes::queue::ASKED_ONCE_MORE,
            format!(
                "the gate was stopped at its memory limit of {}, so it asked once more, for at \
                 least {}",
                bytes(had),
                bytes(least)
            ),
        )
    }
}

impl Stop {
    /// The refusal of a gate that ends here.
    pub(super) fn fault(self, twice: bool) -> Failure {
        let twice = if twice { " again" } else { "" };
        let mut diag = Diagnostic::error(
            &fastgate_diag::codes::queue::COMMAND_NOT_RUN,
            format!(
                "the gate was stopped{twice} at its memory limit of {}",
                bytes(self.had)
            ),
        )
        .note(self.why);
        diag.notes.extend(self.next);
        if self.more {
            diag = diag.next("fastgate gate");
        }
        diag.into()
    }
}
