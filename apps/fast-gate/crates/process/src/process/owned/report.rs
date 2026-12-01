//! How a command's signal watcher reports once its cleanup has finished.

use std::sync::Mutex;

pub struct StopReport {
    pub retirement: Result<(), String>,
    pub scratch_fault: Option<String>,
}

type Reporter = Box<dyn FnOnce(StopReport) -> bool + Send>;
static REPORTER: Mutex<Option<Reporter>> = Mutex::new(None);

/// Let the outer command report its own interruption after the watcher has retired its workloads.
/// Return true to exit 130 after reporting, or false when the foreground already owns a settled
/// result. The handler is process-local and used at most once.
pub fn on_stop(report: impl FnOnce(StopReport) -> bool + Send + 'static) {
    *super::super::lock(&REPORTER) = Some(Box::new(report));
}

pub(super) fn publish(report: StopReport) -> bool {
    let reporter = super::super::lock(&REPORTER).take();
    if let Some(reporter) = reporter {
        return reporter(report);
    }
    match report.retirement {
        Ok(()) => eprintln!("fast-gate: stopped by a signal. Every process of the run ended"),
        Err(why) => eprintln!("fast-gate: stopped by a signal. Retirement was not proved. {why}"),
    }
    if let Some(why) = report.scratch_fault {
        eprintln!("fast-gate: private scratch could not be cleaned: {why}");
    }
    true
}
