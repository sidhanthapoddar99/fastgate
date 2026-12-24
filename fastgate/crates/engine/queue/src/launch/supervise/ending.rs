//! How the launcher ends its run: it asks, kills once the grace is over, and gives up on a run that
//! still shows after that.

use super::super::GRACE;
use super::super::launcher::Tree;
use super::Supervisor;
use crate::machine::handoff::Payload;
use crate::machine::procs::Signal;
use crate::machine::units::signal::{Polite, Tree as Held};
use fastgate_exec::isolation::stop::{StopEvent, StopPlan, StopReason, StopSent, StopStep};
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Asking the run to end, or cutting that short.
type PoliteStep = fn(&mut Polite, Option<Held<'_>>, &Payload) -> Result<(), String>;

impl Supervisor<'_> {
    /// Sends the first step of a stop for `reason` and starts the stop's clock.
    pub(super) fn end_now(&mut self, ending: &mut Option<StopPlan>, reason: StopReason) {
        let step = reason.first();
        match step {
            StopStep::Polite => self.stop(Polite::ask),
            StopStep::Hard => self.signal(Signal::KILL),
        }
        let sent = StopEvent::Sent(StopSent::Sent(step));
        *ending = Some(
            StopPlan::ask(reason, Instant::now())
                .advance(sent)
                .expect("a stop's own first step is a legal move"),
        );
    }

    /// Once the end was asked for: SIGKILL after the grace, and exit 3 when the run still could not be
    /// verified gone after that.
    pub(super) fn escalate(&mut self, ending: &mut Option<StopPlan>) -> Option<i32> {
        let mut plan = (*ending)?;
        let now = Instant::now();
        let mut grace = GRACE;
        if let StopPlan::PoliteSent { reason, .. } = plan {
            if self.at_once.load(Ordering::Relaxed) {
                if !self.polite.cut {
                    plan = StopPlan::PoliteSent { reason, at: now };
                }
                // Again on each look, for a process that was forked during the kill before.
                self.stop(Polite::cut);
            } else if self.polite.due(self.child) {
                self.stop(Polite::ask);
            }
            grace = self.polite.grace();
        }
        let tick = StopEvent::Tick { now, grace };
        let Ok(next) = plan.advance(tick) else {
            return None;
        };
        *ending = Some(next);
        match (plan, next) {
            (StopPlan::PoliteSent { .. }, StopPlan::HardSent { .. }) => self.signal(Signal::KILL),
            (_, StopPlan::Unkillable { .. }) => {
                self.trouble("the run could not be verified gone after SIGKILL");
                return Some(3);
            }
            (_, StopPlan::HardSent { .. }) if self.call.tree != Tree::Child => {
                self.signal(Signal::KILL)
            }
            _ => {}
        }
        None
    }

    /// Takes one step of the polite stop. Signal failures take precedence over later exit status.
    fn stop(&mut self, step: PoliteStep) {
        if self.tree().is_none() && matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let mut polite = std::mem::take(&mut self.polite);
        let sent = step(&mut polite, self.tree(), self.child);
        self.polite = polite;
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }

    /// Signals the verified tree. Signal failures take precedence over later exit status.
    fn signal(&mut self, sig: Signal) {
        let sent = match self.tree() {
            Some(tree) => crate::machine::units::signal::send(tree, sig),
            None => match self.child.try_wait() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => crate::machine::handoff::signal_child(self.child, sig)
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            },
        };
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }
}
