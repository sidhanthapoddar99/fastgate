//! Classify the manager's reply to StartTransientUnit.

use fast_gate_process::client::{RunError, manager_refusal, manual_job_refusal};
use std::{io, process::ExitStatus};

const AUTH_REQUIRED: &str = "Access denied as the requested operation requires interactive authentication. However, interactive authentication has not been enabled by the calling program.";

pub(super) fn outcome(
    status: ExitStatus,
    stderr: &[u8],
    unit: &str,
    properties: &[[&str; 3]],
) -> Result<(), RunError> {
    if status.success() {
        return Ok(());
    }
    if let Some(reply) =
        manager_refusal(status, stderr).filter(|reply| refused_before_job(reply, unit, properties))
    {
        return Err(RunError::Refused(io::Error::other(format!(
            "StartTransientUnit: {reply}"
        ))));
    }
    let stderr = String::from_utf8_lossy(stderr);
    let mut detail = format!("StartTransientUnit exited with {status}");
    if let Some(line) = stderr.lines().map(str::trim).find(|line| !line.is_empty()) {
        detail.push_str(": ");
        detail.extend(line.chars().filter(|ch| !ch.is_control()));
    }
    Err(RunError::Unconfirmed(io::Error::other(detail)))
}

/// Names, authorization and properties are checked before StartTransientUnit builds a job.
/// The transaction also checks the unit's load state and manual start policy before activation.
fn refused_before_job(reply: &str, unit: &str, properties: &[[&str; 3]]) -> bool {
    if matches!(
        reply,
        "Invalid unit name or type." | "Interactive authentication required." | AUTH_REQUIRED
    ) || reply.strip_prefix("Invalid unit name or type: ") == Some(unit)
    {
        return true;
    }
    if let Some(name) = reply
        .strip_prefix("Cannot set property ")
        .and_then(|rest| rest.strip_suffix(", or unknown property."))
    {
        return properties.iter().any(|property| property[0] == name);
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
    use std::os::unix::process::ExitStatusExt;

    const SLICE: &str = "app-fixture.slice";
    const PROPERTIES: [[&str; 3]; 1] = [["ManagedOOMMemoryPressureLimit", "u", "40"]];

    #[test]
    fn only_exact_systemd_pre_job_refusals_prove_non_submission() {
        for reply in [
            "Invalid unit name or type.",
            "Invalid unit name or type: app-fixture.slice",
            "Unit app-fixture.slice is masked.",
            "Unit app.slice is masked.",
            "Unit app-fixture.slice has a bad unit file setting.",
            "Cannot set property ManagedOOMMemoryPressureLimit, or unknown property.",
            "Operation refused, unit app-fixture.slice may be requested by dependency only (it is configured to refuse manual start/stop).",
            "Interactive authentication required.",
            AUTH_REQUIRED,
        ] {
            let stderr = format!("Call failed: {reply}\n");
            assert!(
                matches!(
                    outcome(
                        ExitStatus::from_raw(256),
                        stderr.as_bytes(),
                        SLICE,
                        &PROPERTIES
                    ),
                    Err(RunError::Refused(_))
                ),
                "{reply}"
            );
        }
    }

    #[test]
    fn the_unconfirmed_error_keeps_the_first_nonempty_stderr_line() {
        let stderr = b"\nCall failed: An unrecognized failure.\nMore client output\n";
        let result = outcome(ExitStatus::from_raw(256), stderr, SLICE, &PROPERTIES);
        let Err(RunError::Unconfirmed(error)) = result else {
            panic!("expected an unconfirmed error, got {result:?}");
        };
        assert_eq!(
            error.to_string(),
            "StartTransientUnit exited with exit status: 1: Call failed: An unrecognized failure."
        );
    }

    #[test]
    fn an_ambiguous_create_reply_cannot_prove_non_submission() {
        for stderr in [
            "",
            "Call failed: Unit app-fixture.slice already exists.\n",
            "Call failed: Unit app-fixture.slice was already loaded or has a fragment file.\n",
            "Call failed: Unit app-other.slice is masked.\n",
            "Call failed: Unit ap.slice is masked.\n",
            "Call failed: Invalid unit name or type: app-other.slice\n",
            "Call failed: Cannot set property OtherSetting, or unknown property.\n",
            "Call failed: Connection timed out\n",
            "Call failed: An unrecognized failure.\n",
            "Call failed: Access denied\n",
            "Call failed: Unit app-fixture.slice is masked.\nMore output\n",
            "Unit app-fixture.slice is masked.\n",
        ] {
            assert!(
                matches!(
                    outcome(
                        ExitStatus::from_raw(256),
                        stderr.as_bytes(),
                        SLICE,
                        &PROPERTIES
                    ),
                    Err(RunError::Unconfirmed(_))
                ),
                "{stderr:?}"
            );
        }
        let exact = b"Call failed: Unit app-fixture.slice is masked.\n";
        assert!(outcome(ExitStatus::from_raw(0), exact, SLICE, &PROPERTIES).is_ok());
        assert!(matches!(
            outcome(ExitStatus::from_raw(512), exact, SLICE, &PROPERTIES),
            Err(RunError::Unconfirmed(_))
        ));
    }
}
