//! Ending a unit on every backend by one rule: the stop plan escalates on its clock, and the unit
//! is retired only when a census shows it empty at its backend's bar, never on an exit status.

use super::Unit;
use crate::isolation::handle::Retirement;
use crate::isolation::phase::{Illegal, UnitEvent, UnitPhase};
use crate::isolation::stop::{StopEvent, StopPlan, StopReason, StopSent, StopStep};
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
        let bar = self.kind().retirement();
        let at = Instant::now();
        let mut trouble = String::from("the unit was still populated");
        let mut phase = match UnitPhase::Populated.advance(UnitEvent::StopAsked { reason, at }) {
            Ok(phase) => phase,
            Err(illegal) => return Retirement::Unknown(illegal.to_string()),
        };
        loop {
            phase = match self.send_due(phase, &mut trouble) {
                Ok(phase) => phase,
                Err(illegal) => return Retirement::Unknown(illegal.to_string()),
            };
            let census = self.census();
            if let crate::isolation::handle::Census::Unreadable(why) = &census {
                trouble.clone_from(why);
            }
            phase = match phase.advance(UnitEvent::Census { census, bar }) {
                Ok(UnitPhase::Retired(proof)) => return Retirement::Proved(proof),
                Ok(phase) => phase,
                Err(illegal) => return Retirement::Unknown(illegal.to_string()),
            };
            if matches!(phase, UnitPhase::Stopping(StopPlan::Unkillable { .. })) {
                return match phase.advance(UnitEvent::Deadline) {
                    Ok(UnitPhase::Lost(lost)) => Retirement::Unknown(format!("{lost}: {trouble}")),
                    Ok(_) => Retirement::Unknown(trouble),
                    Err(illegal) => Retirement::Unknown(illegal.to_string()),
                };
            }
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(POLL);
            let tick = StopEvent::Tick {
                now: Instant::now(),
                grace,
            };
            phase = match phase.advance(UnitEvent::Stop(tick)) {
                Ok(phase) => phase,
                Err(illegal) => return Retirement::Unknown(illegal.to_string()),
            };
        }
    }

    /// Sends the step `phase` is due, and notes in `trouble` why it could not be sent. A backend
    /// without a polite stop gets the hard one at the same look, because a look at a busy machine
    /// can outlast the grace, and the next one would then give up with nothing sent.
    fn send_due(&self, mut phase: UnitPhase, trouble: &mut String) -> Result<UnitPhase, Illegal> {
        while let Some(step) = step_due(&phase) {
            let sent = self.stop(step).unwrap_or_else(|why| {
                *trouble = why;
                StopSent::Sent(step)
            });
            let first = matches!(phase, UnitPhase::Stopping(StopPlan::Asked { .. }));
            if first {
                phase = phase.advance(UnitEvent::Stop(StopEvent::Sent(sent)))?;
            }
            if !(first && matches!(sent, StopSent::Unavailable { .. })) {
                break;
            }
        }
        Ok(phase)
    }
}

/// The step a stop sends at this look: its first step once, then the hard step at every look
/// once the plan has turned hard.
fn step_due(phase: &UnitPhase) -> Option<StopStep> {
    match phase {
        UnitPhase::Stopping(StopPlan::Asked { reason, .. }) => Some(reason.first()),
        UnitPhase::Stopping(StopPlan::HardSent { .. }) => Some(StopStep::Hard),
        _ => None,
    }
}
