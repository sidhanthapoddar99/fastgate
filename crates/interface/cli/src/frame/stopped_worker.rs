//! A run worker's last word when a signal stops it. Its producers are ended by the signal's
//! thread; this writes the job report that says so, unless the worker already wrote its own.

use super::emit::{self, Printed};
use fastgate_exec::process::owned;
use std::sync::{Mutex, PoisonError};

/// Whether the worker's own report was written. Held while either side writes, so only one does.
static WRITTEN: Mutex<bool> = Mutex::new(false);

/// Has a signal's stop write the worker's job report, saying the run was interrupted.
pub(super) fn report_on_stop() {
    owned::on_stop(|report| write_once(&stopped(report)));
}

/// The job report of a worker a signal stopped.
fn stopped(report: owned::StopReport) -> Printed {
    let exit = u8::try_from(owned::STOPPED_EXIT).unwrap_or(u8::MAX);
    emit::job_failed("run", &[super::events::stopped(report)], exit)
}

/// Writes the worker's settled report, unless a signal's stop is under way: then the stop's thread
/// writes the report and ends the process, so this never returns.
pub(super) fn write(printed: &Printed) -> u8 {
    let mut written = WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    if owned::stopping() && !*written {
        drop(written);
        owned::hold_if_stopping();
        unreachable!("a stop under way never ends but by exiting");
    }
    *written = true;
    emit::write(printed)
}

/// Writes `printed` if no report was written yet. True when it was, so the stop ends the process.
fn write_once(printed: &Printed) -> bool {
    let mut written = WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    if *written {
        return false;
    }
    *written = true;
    emit::write(printed);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::run as code;

    /// The stop's report says the run was interrupted, exits 130, and is written only once.
    #[test]
    fn a_stopped_worker_reports_the_interruption_once() {
        let printed = stopped(owned::StopReport {
            retirement: Ok(()),
            scratch_fault: None,
        });
        assert_eq!(printed.exit, owned::STOPPED_EXIT as u8);
        assert!(
            printed.stdout.contains(code::INTERRUPTED.id),
            "{}",
            printed.stdout
        );
        assert!(write_once(&printed));
        assert!(!write_once(&printed));
    }
}
