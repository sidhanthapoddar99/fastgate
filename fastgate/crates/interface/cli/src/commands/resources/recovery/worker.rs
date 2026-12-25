//! What a worker that has ended leaves behind. Its starter ends that, and still holds the queue
//! grant for it.

use super::{Report, Retired, root};
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::db::BAD_STATE};
use fastgate_queue::Lease;
use fastgate_store::Home;

/// Ends the services that the worker of `lease` left. A caller whose worker left a report adds a
/// failure here to that report, so the verdicts that finished stay beside it.
pub(in crate::commands) fn finish(lease: &Lease) -> Result<(), Failure> {
    if lease.external_memory() == 0 {
        return Ok(());
    }
    let keys = lease.services_to_retire()?;
    if keys.is_empty() {
        return Ok(());
    }
    let home = Home::open(&fastgate_store::locate()?)?;
    let retired = Retired {
        store: lease.store(),
        registration: &lease.registration(),
    };
    let mut report = Report {
        automatic: true,
        ..Default::default()
    };
    report.inspect(root(home.root())?, &retired, keys, true, &|| Ok(()))?;
    report.checked()?;
    all_ended(lease.services_to_retire()?.is_empty())
}

/// A record that nobody here could read or end still charges its memory, so the run says so.
fn all_ended(ended: bool) -> Result<(), Failure> {
    if ended {
        return Ok(());
    }
    let why = "the external services belong to a different home";
    Err(Diagnostic::error(&BAD_STATE, why)
        .note("External memory is still charged. Resolve ownership or Docker availability and run fastgate resources gc.")
        .into())
}

/// A failed cleanup must block a pass without hiding what stopped the worker.
pub(in crate::commands) fn with_launch_error<T>(
    launch: &fastgate_diag::Result<T>,
    mut cleanup: Failure,
) -> Failure {
    if let Err(primary) = launch {
        cleanup.0.insert(0, *primary.clone());
    }
    cleanup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_cleanup_keeps_the_launch_error_first() {
        let launched = Err::<(), _>(Diagnostic::error(&BAD_STATE, "launch").boxed());
        let cleanup = Diagnostic::error(&BAD_STATE, "cleanup").into();
        let failure = with_launch_error(&launched, cleanup);
        let causes: Vec<_> = failure.0.iter().map(|d| d.cause.as_str()).collect();
        assert_eq!(causes, ["launch", "cleanup"]);
    }

    #[test]
    fn a_service_that_stays_charged_is_a_fault() {
        assert!(all_ended(true).is_ok());
        let failure = all_ended(false).expect_err("a service is still charged");
        assert!(failure.0[0].cause.contains("different home"));
        assert!(
            failure.0[0]
                .notes
                .iter()
                .any(|note| note.contains("fastgate resources gc")),
            "{:?}",
            failure.0[0].notes
        );
    }
}
