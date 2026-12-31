//! Ends the services of a worker that has ended, while its starter still holds the grant.
use super::{Report, Retired, root};
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue::LEFT_FOR_ANOTHER_HOME};
use fastgate_queue::Lease;
use fastgate_resources::Entry;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeSet;

/// Retires what the worker of `lease` left. A caller whose worker left a report adds a failure here
/// to that report, so the verdicts that finished stay beside it.
pub(in crate::commands) fn finish(
    lease: &Lease,
    (home, project, loaded): (&Home, &ProjectId, &Loaded),
    stopped: bool,
) -> Result<(), Failure> {
    let cleanup = retired(lease);
    if !loaded.project.resource.is_empty() {
        let clean = cleanup.as_ref().ok().filter(|_| stopped);
        let place = (home, project, loaded.root.as_path());
        crate::commands::open_ends::borrowed::finish(place, lease.run(), clean);
    }
    cleanup.map(drop)
}

fn retired(lease: &Lease) -> Result<BTreeSet<fastgate_base::RunId>, Failure> {
    if lease.external_memory() == 0 {
        return Ok(BTreeSet::new());
    }
    let keys = lease.services_to_retire()?;
    if keys.is_empty() {
        return Ok(BTreeSet::new());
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
    report.report_stuck();
    let clean = std::mem::take(&mut report.clean);
    report.checked()?;
    none_left(&lease.services_to_retire()?)?;
    Ok(clean)
}

/// Every service of this home has ended or was told by now, so each receipt in `left` is of a home
/// that this one cannot act for. Its memory stays charged, so the run must not end as if it were
/// gone.
fn none_left(left: &BTreeSet<String>) -> Result<(), Failure> {
    if left.is_empty() {
        return Ok(());
    }
    let names = left.iter().filter_map(|key| Entry::stated(key));
    let names: BTreeSet<_> = names.map(|(name, _)| format!("`{name}`")).collect();
    let mut why = "the external services belong to a different home".to_owned();
    if !names.is_empty() {
        let names: Vec<_> = names.into_iter().collect();
        why = format!("{why}: {}", names.join(", "));
    }
    Err(Diagnostic::error(&LEFT_FOR_ANOTHER_HOME, why)
        .note("their memory is still charged")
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
    use super::super::fault;
    use super::*;

    #[test]
    fn failed_worker_cleanup_preserves_the_primary_launch_error() {
        let launched = Err::<(), _>(fault("launch").boxed());
        let failure = with_launch_error(&launched, fault("cleanup").into());
        let causes: Vec<_> = failure.0.iter().map(|d| d.cause.as_str()).collect();
        assert_eq!(causes, ["launch", "cleanup"]);
    }

    /// Only the home that made a receipt can check it.
    #[test]
    fn a_service_of_another_home_that_is_left_fails_the_run_and_is_named() {
        assert!(none_left(&BTreeSet::new()).is_ok());
        let owner = fastgate_resources::Owner::new("other", "command/1", "run", 7);
        let key = owner.intent("mail", 1).encode().unwrap();
        assert!(matches!(Entry::decode(&key, "home", "run", 7), Ok(None)));
        let failure = none_left(&BTreeSet::from([key])).expect_err("a service is left");
        let [left] = &failure.0[..] else {
            panic!("{:?}", failure.0)
        };
        assert_eq!(left.code.id, "FG8040");
        assert_eq!(
            left.cause,
            "the external services belong to a different home: `mail`"
        );
    }
}
