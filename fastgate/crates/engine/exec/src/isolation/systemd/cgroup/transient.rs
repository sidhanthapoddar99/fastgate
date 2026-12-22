//! StartTransientUnit through `busctl --user`: the one call's words, and what the manager's
//! reply proves. Each caller chooses the unit's properties and how it runs the client. The
//! question whether the manager holds a unit goes the same way.

use crate::isolation::systemd::client::{
    Capture, RunError, bus_connect_refusal, busctl_timeout, manager_refusal, manual_job_refusal,
    plain_busctl_stderr, run_tracked_until,
};
use std::process::{Command, ExitStatus};
use std::{io, time::Instant};

/// The manager's reply when it already holds as many unit names as it allows. Only loading a unit
/// adds a name, and every unit a start needs is loaded before its job is made.
const TOO_MANY_UNITS: &str = "Argument list too long";
const AUTH_REQUIRED: &str = "Access denied as the requested operation requires interactive authentication. However, interactive authentication has not been enabled by the calling program.";

/// Adds the words that start the transient unit `name` with `properties`, each a name, a D-Bus
/// type and a value, in one call that fails rather than replace a unit of that name. The unit
/// leaves no drop-in file behind and goes away when it stops.
pub fn call(cmd: &mut Command, deadline: Instant, name: &str, properties: &[[&str; 3]]) {
    call_with_lists(cmd, deadline, name, properties, &[]);
}

/// As [`call`], with extra string-array (`as`) properties such as `BindsTo` and `After`.
pub fn call_with_lists(
    cmd: &mut Command,
    deadline: Instant,
    name: &str,
    properties: &[[&str; 3]],
    lists: &[(&str, &[&str])],
) {
    let count = properties.len() + lists.len();
    manager_call(cmd, deadline, ["StartTransientUnit", "ssa(sv)a(sa(sv))"])
        .args([name, "fail", &count.to_string()])
        .args(properties.iter().flatten());
    for (key, items) in lists {
        cmd.args([*key, "as", &items.len().to_string()])
            .args(*items);
    }
    cmd.arg("0");
}

fn manager_call<'a>(cmd: &'a mut Command, deadline: Instant, method: [&str; 2]) -> &'a mut Command {
    super::manager::manager_bus(cmd);
    cmd.args([
        "--user",
        &busctl_timeout(deadline),
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    ])
    .args(method)
}

/// Makes the call with `cmd`, a bare `busctl`, and returns how it ended and what it wrote.
pub fn submit(
    mut cmd: Command,
    deadline: Instant,
    name: &str,
    properties: &[[&str; 3]],
) -> Result<(ExitStatus, Vec<u8>), RunError> {
    call(&mut cmd, deadline, name, properties);
    run(cmd, deadline)
}

/// Whether the manager holds a unit named `name`, in any state, asked with `cmd`, a bare `busctl`.
/// The manager answers one bus's requests in order, so the answer counts every start sent before.
pub fn holds(mut cmd: Command, deadline: Instant, name: &str) -> Result<bool, String> {
    manager_call(&mut cmd, deadline, ["GetUnit", "s"]).arg(name);
    let (status, stderr) = run(cmd, deadline).map_err(|why| why.into_io().to_string())?;
    if status.success() {
        return Ok(true);
    }
    if manager_refusal(status, &stderr) == Some(&format!("Unit {name} not loaded.")) {
        return Ok(false);
    }
    let failure = failure("GetUnit", status, &stderr);
    Err(format!(
        "systemd did not say whether it holds {name}: {failure}"
    ))
}

fn run(mut cmd: Command, deadline: Instant) -> Result<(ExitStatus, Vec<u8>), RunError> {
    plain_busctl_stderr(&mut cmd);
    run_tracked_until(&mut cmd, Capture::Stderr, deadline)
}

fn failure(method: &str, status: ExitStatus, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let mut detail = format!("{method} exited with {status}");
    if let Some(line) = stderr.lines().map(str::trim).find(|line| !line.is_empty()) {
        detail.push_str(": ");
        detail.extend(line.chars().filter(|ch| !ch.is_control()));
    }
    detail
}

/// What a finished call proves: started, refused before the manager made a job, or not known.
pub fn outcome(
    status: ExitStatus,
    stderr: &[u8],
    unit: &str,
    properties: &[[&str; 3]],
) -> Result<(), RunError> {
    if status.success() {
        return Ok(());
    }
    if let Some(reply) = manager_refusal(status, stderr)
        .filter(|reply| refused_before_job(reply, unit, properties))
        .or_else(|| bus_connect_refusal(status, stderr))
    {
        return Err(RunError::Refused(io::Error::other(format!(
            "StartTransientUnit: {reply}"
        ))));
    }
    Err(RunError::Unconfirmed(io::Error::other(failure(
        "StartTransientUnit",
        status,
        stderr,
    ))))
}

/// Names, authorization and properties are checked before StartTransientUnit builds a job.
/// The transaction also checks the unit's load state, limits and manual start policy before activation.
fn refused_before_job(reply: &str, unit: &str, properties: &[[&str; 3]]) -> bool {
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
        .map(|reply| (format!("Call failed: {reply}\n"), true));
        let connect_refusals = [
            "Failed to connect to user scope bus via local transport: No such file or directory\n",
            "Failed to connect to bus: No such file or directory\n",
        ]
        .map(|stderr| (stderr.to_owned(), true));
        let ambiguous = [
            "",
            "Call failed: Unit app-fixture.slice already exists.\n",
            "Call failed: Unit app-fixture.slice was already loaded or has a fragment file.\n",
            "Call failed: Unit app-other.slice is masked.\n",
            "Call failed: Unit ap.slice is masked.\n",
            "Call failed: Invalid unit name or type: app-other.slice\n",
            "Call failed: Cannot set property OtherSetting, or unknown property.\n",
            "Call failed: Value specified in OtherSetting is out of range\n",
            "Call failed: Concurrency limit of the slice unit 'app.slice' (or any of its parents) the unit 'app-other.slice' is contained in has been reached, refusing start job.\n",
            "Call failed: Connection timed out\n",
            "Call failed: An unrecognized failure.\n",
            "Call failed: Access denied\n",
            "Call failed: Unit app-fixture.slice is masked.\nMore output\n",
            "Unit app-fixture.slice is masked.\n",
            "Failed to connect to user scope bus via local transport: No such file or directory\nMore output\n",
        ]
        .map(|stderr| (stderr.to_owned(), false));
        for (stderr, expected_refusal) in refusals
            .into_iter()
            .chain(connect_refusals)
            .chain(ambiguous)
        {
            let outcome = outcome(
                ExitStatus::from_raw(256),
                stderr.as_bytes(),
                SLICE,
                &PROPERTIES,
            );
            assert!(
                matches!(
                    (expected_refusal, outcome),
                    (true, Err(RunError::Refused(_))) | (false, Err(RunError::Unconfirmed(_)))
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

    #[test]
    fn every_manager_call_takes_the_bus_of_its_runtime_folder() {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut start = Command::new("busctl");
        start.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/payload/bus");
        call(&mut start, deadline, SLICE, &PROPERTIES);
        let mut lookup = Command::new("busctl");
        lookup.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/payload/bus");
        manager_call(&mut lookup, deadline, ["GetUnit", "s"]);
        for cmd in [start, lookup] {
            let bus = cmd
                .get_envs()
                .find(|(name, _)| *name == "DBUS_SESSION_BUS_ADDRESS");
            assert_eq!(bus, Some(("DBUS_SESSION_BUS_ADDRESS".as_ref(), None)));
        }
    }

    #[test]
    fn the_call_carries_the_unit_its_properties_and_no_auxiliary_units() {
        let mut cmd = Command::new("busctl");
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let properties = [["Description", "s", "a claim"], ["MemorySwapMax", "t", "0"]];
        call(&mut cmd, deadline, SLICE, &properties);
        let words: Vec<_> = cmd.get_args().map(|w| w.to_str().expect("UTF-8")).collect();
        assert_eq!(words[0], "--user");
        assert!(words[1].starts_with("--timeout="), "{}", words[1]);
        assert_eq!(
            words[2..],
            [
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                SLICE,
                "fail",
                "2",
                "Description",
                "s",
                "a claim",
                "MemorySwapMax",
                "t",
                "0",
                "0",
            ]
        );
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
}
