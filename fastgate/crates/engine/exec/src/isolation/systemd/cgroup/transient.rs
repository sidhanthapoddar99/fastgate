//! What it proves that the manager's StartTransientUnit brought no unit.

use crate::isolation::systemd::bus::CallError;
use crate::isolation::systemd::client::{RunError, manual_job_refusal};
use std::io;

/// The manager's reply when it already holds as many unit names as it allows. Only loading a unit
/// adds a name, and every unit a start needs is loaded before its job is made.
const TOO_MANY_UNITS: &str = "Argument list too long";
const AUTH_REQUIRED: &str = "Access denied as the requested operation requires interactive authentication. However, interactive authentication has not been enabled by the calling program.";

/// What the failed call for the transient unit `unit` with `properties` proves: the request was
/// never sent, the manager refused it before it made a job, or the unit may start all the same.
pub(crate) fn unproved(fault: CallError, unit: &str, properties: &[&str]) -> RunError {
    let replied = |reply: &str| io::Error::other(format!("StartTransientUnit: {reply}"));
    match fault {
        CallError::Unsent(why) => {
            let text = format!("the request was not sent: {why}");
            RunError::NotSpawned(io::Error::new(why.kind(), text))
        }
        CallError::Refused(reply) if refused_before_job(&reply, unit, properties) => {
            RunError::Refused(replied(&reply))
        }
        CallError::Refused(reply) => RunError::Unconfirmed(replied(&reply)),
        CallError::Unanswered(why) => RunError::Unconfirmed(why),
    }
}

/// Names, authorization and properties are checked before StartTransientUnit builds a job.
/// The transaction also checks the unit's load state, limits and manual start policy before activation.
fn refused_before_job(reply: &str, unit: &str, properties: &[&str]) -> bool {
    if matches!(
        reply,
        "Invalid unit name or type."
            | "Interactive authentication required."
            | AUTH_REQUIRED
            | "Transaction order is cyclic. See system logs for details."
            | TOO_MANY_UNITS
    ) || reply.strip_prefix("Invalid unit name or type: ") == Some(unit)
    {
        return true;
    }
    if (reply.starts_with("Concurrency limit of the slice unit ")
        && reply.contains(&format!(" the unit '{unit}' "))
        && reply.ends_with(" has been reached, refusing start job."))
        || reply.starts_with("Transaction contains conflicting jobs ")
        || reply
            .strip_prefix("Transaction for ")
            .and_then(|rest| rest.strip_prefix(unit))
            .is_some_and(|rest| rest.starts_with('/') && rest.contains(" is destructive "))
    {
        return true;
    }
    if let Some(name) = reply
        .strip_prefix("Cannot set property ")
        .and_then(|rest| rest.strip_suffix(", or unknown property."))
        .or_else(|| {
            reply
                .strip_prefix("Value specified in ")
                .and_then(|rest| rest.strip_suffix(" is out of range"))
        })
    {
        return properties.contains(&name);
    }
    if let Some(name) = reply.strip_prefix("Unit ").and_then(|rest| {
        rest.strip_suffix(" is masked.")
            .or_else(|| rest.strip_suffix(" has a bad unit file setting."))
    }) {
        // An enclosing slice is a required dependency of the one being started.
        return name == unit
            || name
                .strip_suffix(".slice")
                .and_then(|stem| unit.strip_prefix(stem))
                .is_some_and(|tail| tail.starts_with('-'));
    }
    manual_job_refusal(reply) == Some(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLICE: &str = "app-fixture.slice";
    const PROPERTIES: [&str; 1] = ["ManagedOOMMemoryPressureLimit"];

    fn proof(fault: CallError) -> RunError {
        unproved(fault, SLICE, &PROPERTIES)
    }

    #[test]
    fn only_exact_systemd_pre_job_refusals_prove_non_submission() {
        let refusals = [
            "Invalid unit name or type.",
            "Invalid unit name or type: app-fixture.slice",
            "Unit app-fixture.slice is masked.",
            "Unit app.slice is masked.",
            "Unit app-fixture.slice has a bad unit file setting.",
            "Cannot set property ManagedOOMMemoryPressureLimit, or unknown property.",
            "Value specified in ManagedOOMMemoryPressureLimit is out of range",
            TOO_MANY_UNITS,
            "Concurrency limit of the slice unit 'app.slice' (or any of its parents) the unit 'app-fixture.slice' is contained in has been reached, refusing start job.",
            "Transaction order is cyclic. See system logs for details.",
            "Transaction contains conflicting jobs 'start' and 'stop' for app-fixture.slice.",
            "Transaction for app-fixture.slice/start is destructive (other.slice has 'stop' job queued, but 'start' is included in transaction).",
            "Operation refused, unit app-fixture.slice may be requested by dependency only (it is configured to refuse manual start/stop).",
            "Interactive authentication required.",
            AUTH_REQUIRED,
        ]
        .map(|reply| (reply, true));
        let ambiguous = [
            "",
            "Unit app-fixture.slice already exists.",
            "Unit app-fixture.slice was already loaded or has a fragment file.",
            "Unit app-other.slice is masked.",
            "Unit ap.slice is masked.",
            "Invalid unit name or type: app-other.slice",
            "Cannot set property OtherSetting, or unknown property.",
            "Value specified in OtherSetting is out of range",
            "Concurrency limit of the slice unit 'app.slice' (or any of its parents) the unit 'app-other.slice' is contained in has been reached, refusing start job.",
            "Connection timed out",
            "An unrecognized failure.",
            "Access denied",
            "Unit app-fixture.slice is masked.\nMore output",
            "Remote peer disconnected",
        ]
        .map(|reply| (reply, false));
        for (reply, before_a_job) in refusals.into_iter().chain(ambiguous) {
            let proof = proof(CallError::Refused(reply.to_owned()));
            assert_eq!(
                matches!(proof, RunError::Refused(_)),
                before_a_job,
                "{reply:?}"
            );
            assert!(!matches!(proof, RunError::NotSpawned(_)), "{reply:?}");
            assert_eq!(
                proof.into_io().to_string(),
                format!("StartTransientUnit: {reply}")
            );
        }
    }

    #[test]
    fn only_a_request_that_never_left_proves_that_none_was_made() {
        let fault = || io::Error::new(io::ErrorKind::TimedOut, "fixture");
        let RunError::NotSpawned(unsent) = proof(CallError::Unsent(fault())) else {
            panic!("no request left this process");
        };
        assert_eq!(unsent.kind(), io::ErrorKind::TimedOut);
        let unanswered = proof(CallError::Unanswered(fault()));
        assert!(matches!(unanswered, RunError::Unconfirmed(_)));
    }
}
