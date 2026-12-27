//! A run worker's last word when a signal stops it. Its producers are ended by the signal's
//! thread; this writes the job report that says so, unless the worker already wrote its own.

use super::emit::{self, Printed};
use fastgate_base::sync::lock;
use fastgate_exec::process::owned;
use std::sync::Mutex;

/// Only run workers receive input at offset zero. Other workers have fixed-size captures.
struct Output {
    handed: bool,
    written: bool,
}

/// Held while either side writes, so only one does.
static OUTPUT: Mutex<Output> = Mutex::new(Output {
    handed: false,
    written: false,
});

/// Has a signal's stop write the worker's job report, saying the run was interrupted.
pub(super) fn report_on_stop(plan: &super::WorkerPlan) {
    use super::WorkerPlan;
    lock(&OUTPUT).handed = matches!(plan, WorkerPlan::Run { .. } | WorkerPlan::Target { .. });
    owned::on_stop(|report| write_once(&stopped(report)));
}

/// A coordinator can outlive its interrupt budget while a worker cleans up.
/// Keep the latest verified rows for the same single writer that handles a
/// forced stop. A cooperative exit still writes its ordinary, final report.
pub(crate) fn preserve(mut outcome: super::spec::Outcome) {
    owned::on_stop(move |report| {
        let why = super::events::stopped(report);
        if let Some(printed) = outcome.supervised_output()
            && let Some(doc) = printed.run_document.as_mut()
            && let Some(rows) = doc["diagnostics"].as_array_mut()
        {
            rows.push(serde_json::json!(super::render::json(&why)));
            printed.stderr.push_str(&super::render::text(&why));
            write_once(&emit::job_result("run", Ok(outcome)))
        } else {
            write_once(&emit::job_failed("run", &[why], super::events::INTERRUPTED))
        }
    });
}

/// The job report of a worker a signal stopped.
fn stopped(report: owned::StopReport) -> Printed {
    let exit = u8::try_from(owned::STOPPED_EXIT).unwrap_or(u8::MAX);
    emit::job_failed("run", &[super::events::stopped(report)], exit)
}

fn publish(printed: &Printed, output: &mut Output) -> u8 {
    output.written = true;
    if output.handed
        && printed.exit != 0
        && let Err(why) = fastgate_link::report::before_refusal()
    {
        eprintln!("fastgate: could not prepare the worker's report: {why}");
        return 3;
    }
    emit::write(printed)
}

/// Writes the worker's settled report, unless a signal's stop is under way: then the stop's thread
/// writes the report and ends the process, so this never returns.
pub(super) fn write(printed: &Printed) -> u8 {
    let mut output = lock(&OUTPUT);
    if owned::stopping() && !output.written {
        drop(output);
        owned::hold_if_stopping();
        unreachable!("a stop under way never ends but by exiting");
    }
    publish(printed, &mut output)
}

/// Writes `printed` if no report was written yet. True when it was, so the stop ends the process.
fn write_once(printed: &Printed) -> bool {
    let mut output = lock(&OUTPUT);
    if output.written {
        return false;
    }
    publish(printed, &mut output);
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
