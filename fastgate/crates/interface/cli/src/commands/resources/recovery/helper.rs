//! A release can outlive both the original runner and a killed collector.
use super::{BTreeSet, Entry, Retired};
use fastgate_exec::process::capture::Session;
use fastgate_resources::Phase;
use fastgate_run::session::ResourceFault;

fn prefix(root: &str) -> String {
    format!("{}helper/", Entry::home_prefix(root))
}

pub(super) fn scope<'a>(root: &str, keys: &'a BTreeSet<String>) -> Option<&'a str> {
    if keys.len() != 1 {
        return None;
    }
    keys.first()?.strip_prefix(&prefix(root))
}

pub(super) fn finish(
    retired: &Retired<'_>,
    keys: &BTreeSet<String>,
    scope: &str,
) -> Result<(), String> {
    Session::recover_scope(scope)?;
    retired
        .store
        .services_retired(retired.registration, keys)
        .map_err(|d| d.cause)
}

pub(super) fn with_grant<T>(
    root: &str,
    entry: &Entry,
    retired: &Retired<'_>,
    automatic: bool,
    run: impl FnOnce(
        &Session,
        Option<fastgate_schedule::model::Registration>,
    ) -> Result<T, ResourceFault>,
) -> Result<T, ResourceFault> {
    let capture = Session::new().map_err(|_| "cannot supervise stop")?;
    let Some(stop) = entry.stop.as_ref().filter(|s| {
        entry.kept.is_some() && matches!(s.phase, Phase::Ready { .. }) && !(automatic && s.retried)
    }) else {
        // The abandoned copy's original runner grant is still held.
        return run(&capture, None);
    };
    let scope = capture.recovery_scope()?;
    let handle = format!("{}{scope}", prefix(root));
    let global = fastgate_workspace::config::load_global(root.as_ref())
        .map_err(|_| "cannot read the recovery budget")?;
    let limits = crate::commands::queue::limits(&global.global.reserve).map_err(|d| d.cause)?;
    let queue = fastgate_queue::Queue::new(retired.store.clone(), limits);
    let lease = queue
        .admit_service_cleanup(
            retired.registration,
            stop.recovery_memory(true),
            handle.clone(),
            &fastgate_store::Area::Resources.path(root.as_ref()),
            capture.recovery_parent()?,
        )
        .map_err(|d| d.cause)?;
    let result = run(&capture, Some(lease.registration()));
    drop(capture);
    if result.is_err() {
        Session::recover_scope(&scope)?;
    }
    retired
        .store
        .services_retired(&lease.registration(), &BTreeSet::from([handle]))
        .map_err(|d| d.cause)?;
    lease
        .release()
        .map_err(|_| "could not return the cleanup grant")?;
    result
}
