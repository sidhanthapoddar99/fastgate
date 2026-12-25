//! Ending a unit on every backend by one rule: the stop plan escalates on its clock, and the unit
//! is retired only when a census shows it empty at its backend's bar, never on an exit status.

use super::Unit;
use crate::capabilities::Proof;
use crate::isolation::handle::{Census, Retirement};
use crate::isolation::stop::{Illegal, StopEvent, StopPlan, StopReason, StopSent, StopStep};
use std::time::{Duration, Instant};

/// How often a stop looks at the unit again.
const POLL: Duration = Duration::from_millis(20);

impl Unit {
    /// Stops the unit's work for `reason` and waits for a census that shows it empty at its
    /// backend's bar. The first step follows the reason; a polite step that is not answered within
    /// `grace` turns hard, and a hard step is sent again at every look, so a process forked during
    /// the stop is killed too. A unit still not shown empty twice the grace after the stop was
    /// asked for is `Unknown`, with the last census or signal error that kept it so.
    pub fn retire(&self, reason: StopReason, grace: Duration) -> Retirement {
        self.note_retire();
        self.drive(StopPlan::ask(reason, Instant::now()), grace)
            .unwrap_or_else(|illegal| Retirement::Unknown(illegal.to_string()))
    }

    /// Moves `plan` on until the unit is shown empty or the plan gives up.
    fn drive(&self, mut plan: StopPlan, grace: Duration) -> Result<Retirement, Illegal> {
        let bar = self.kind().retirement();
        let mut trouble = String::from("the unit was still populated");
        loop {
            plan = self.send_due(plan, &mut trouble)?;
            let census = self.census();
            if let Some(proof) = proved(&census, bar) {
                return Ok(Retirement::Proved(proof));
            }
            if let Census::Unreadable(why) = census {
                trouble = why;
            }
            if matches!(plan, StopPlan::Unkillable { .. }) {
                return Ok(Retirement::Unknown(format!(
                    "the unit was not shown empty before its deadline: {trouble}"
                )));
            }
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(POLL);
            let now = Instant::now();
            plan = plan.advance(StopEvent::Tick { now, grace })?;
        }
    }

    /// Sends the step `plan` is due, and notes in `trouble` why it could not be sent. A backend
    /// without a polite stop gets the hard one at the same look, because a look at a busy machine
    /// can outlast the grace, and the next one would then give up with nothing sent.
    fn send_due(&self, mut plan: StopPlan, trouble: &mut String) -> Result<StopPlan, Illegal> {
        while let Some(step) = step_due(&plan) {
            let sent = self.stop(step).unwrap_or_else(|why| {
                *trouble = why;
                StopSent::Sent(step)
            });
            let first = matches!(plan, StopPlan::Asked { .. });
            if first {
                plan = plan.advance(StopEvent::Sent(sent))?;
            }
            if !(first && matches!(sent, StopSent::Unavailable { .. })) {
                break;
            }
        }
        Ok(plan)
    }
}

/// The proof that retires a unit: a census that found it empty, at `bar` or above.
fn proved(census: &Census, bar: Proof) -> Option<Proof> {
    match census {
        Census::Empty(proof) if proof.meets(bar) => Some(*proof),
        _ => None,
    }
}

/// The step a stop sends at this look: its first step once, then the hard step at every look
/// once the plan has turned hard.
fn step_due(plan: &StopPlan) -> Option<StopStep> {
    match plan {
        StopPlan::Asked { reason, .. } => Some(reason.first()),
        StopPlan::HardSent { .. } => Some(StopStep::Hard),
        StopPlan::PoliteSent { .. } | StopPlan::Unkillable { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_census_that_meets_the_backends_bar_retires_a_unit() {
        let empty = |proof| Census::Empty(proof);
        assert_eq!(proved(&empty(Proof::Observed), Proof::Kernel), None);
        assert_eq!(
            proved(&empty(Proof::Observed), Proof::Observed),
            Some(Proof::Observed)
        );
        assert_eq!(
            proved(&empty(Proof::Kernel), Proof::Observed),
            Some(Proof::Kernel)
        );
        for census in [
            Census::Populated { members: Some(2) },
            Census::Unreadable("fixture".into()),
        ] {
            assert_eq!(proved(&census, Proof::Observed), None, "{census:?}");
        }
    }

    #[test]
    fn a_plan_turned_hard_sends_its_kill_again_at_every_look() {
        let at = Instant::now();
        let asked = |reason| step_due(&StopPlan::ask(reason, at));
        assert_eq!(asked(StopReason::Cancel), Some(StopStep::Polite));
        assert_eq!(asked(StopReason::OverLimit), Some(StopStep::Hard));
        let reason = StopReason::Cancel;
        assert_eq!(step_due(&StopPlan::PoliteSent { reason, at }), None);
        assert_eq!(
            step_due(&StopPlan::HardSent { reason, at }),
            Some(StopStep::Hard)
        );
    }
}
