//! Join a lane's process retirement and authenticated verdict.

use super::fault;
use crate::commands::gate::{Lane, capture::Captured, report::Report};
use crate::frame::spec::Failure;
use fastgate_queue::{Ended, launch::Interrupt};
use std::fs::File;

pub(super) fn settle(
    report: &mut Report,
    lane: Lane,
    capture: File,
    launched: fastgate_diag::Result<Option<fastgate_queue::Finished>>,
    interrupt: &Interrupt,
    grant: u64,
) -> Result<(), Failure> {
    let captured = Captured::read(capture);
    if interrupt.requested() {
        if let Ok(captured) = captured {
            captured.recover(report, lane);
        }
        report.interrupt_worker();
        if let Err(error) = launched {
            report.add([(*error).note("the interrupted gate worker's retirement was not proved")]);
        }
        return Ok(());
    }
    let captured = captured?;
    let settled = complete(report, lane, &captured, launched, grant);
    if settled.is_err() {
        // A worker can settle a red rung before its final report is available.
        // Keep that verified red when reporting a later settlement failure.
        captured.recover(report, lane);
    }
    if interrupt.requested() && report.exit() != 130 {
        report.interrupt_worker();
        return Ok(());
    }
    settled
}

fn complete(
    report: &mut Report,
    lane: Lane,
    captured: &Captured,
    launched: fastgate_diag::Result<Option<fastgate_queue::Finished>>,
    grant: u64,
) -> Result<(), Failure> {
    let finished = launched?
        .filter(|finished| finished.left == 0)
        .ok_or_else(|| fault("the gate worker's retirement could not be proved"))?;
    let Ended::Exited(status) = finished.ended else {
        return Err(fault(format!(
            "the gate worker did not settle ({:?})",
            finished.ended
        )));
    };
    let exit = status.code().and_then(|code| u8::try_from(code).ok());
    let Some(exit @ (0 | 1 | 3 | 130)) = exit else {
        return Err(fault(format!("the gate worker did not settle ({status})")));
    };
    report.complete_lane(captured.final_report()?, lane, exit)?;
    report.observe_insight_memory(lane, grant, &finished);
    Ok(())
}
