//! Join the worker's process retirement and authenticated verdict.

use super::fault;
use crate::commands::ladder::{capture::Captured, report::Report, retirement};
use crate::frame::spec::Failure;
use crate::selection::step::Step;
use fastgate_queue::{Ended, launch::Interrupt};
use std::fs::File;

/// Settles `report` from the `capture` file, where the worker's own output starts at the offset.
pub(super) fn settle(
    report: &mut Report,
    capture: (File, u64),
    launched: fastgate_diag::Result<Option<fastgate_queue::Finished>>,
    interrupt: &Interrupt,
    grant: u64,
) -> Result<(), Failure> {
    let captured = Captured::read(capture.0, capture.1);
    if interrupt.requested() {
        if let Ok(captured) = captured {
            captured.recover(report);
            if let Ok(last) = captured.final_report() {
                report.take_times(last);
            }
        }
        report.interrupt_worker();
        if let Err(error) = launched {
            report.add([
                (*error).note("it is not proved that the interrupted worker of the run ended")
            ]);
        }
        return Ok(());
    }
    let captured = captured?;
    let settled = complete(report, &captured, launched, grant);
    if settled.is_err() {
        // A worker can settle a red rung before its final report is available.
        // Keep that verified red when reporting a later settlement failure.
        captured.recover(report);
    }
    if interrupt.requested() && report.exit() != 130 {
        report.interrupt_worker();
        return Ok(());
    }
    settled
}

fn complete(
    report: &mut Report,
    captured: &Captured,
    launched: fastgate_diag::Result<Option<fastgate_queue::Finished>>,
    grant: u64,
) -> Result<(), Failure> {
    let unproved = || fault("it could not be proved that the worker of the run ended");
    let finished = launched?.ok_or_else(unproved)?;
    let exit = retirement::queued(&finished.ended, finished.left);
    let Some(exit @ (0..=3 | 130)) = exit else {
        return Err(match &finished.ended {
            _ if finished.left != 0 => unproved(),
            Ended::Exited(status) => {
                fault(format!("the worker of the run did not settle ({status})"))
            }
            other => fault(format!("the worker of the run did not settle ({other:?})")),
        });
    };
    report.complete_worker(captured.final_report()?, exit)?;
    if let Some(usage) = &finished.temp {
        report.rungs[Step::Test].attach_temp(usage)?;
    }
    report.observe_insight_memory(grant, &finished);
    Ok(())
}
