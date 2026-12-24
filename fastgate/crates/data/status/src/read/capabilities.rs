//! What fastgate can use on this machine, each with its state and the command that turns it on.
//! The views only show these; each change is made by the command named, so an agent without a
//! terminal can make the same change.

use crate::doc::{Capability, Switch};
#[cfg(target_os = "linux")]
use fastgate_exec::capabilities::writes::{self, Placed};
use fastgate_exec::capabilities::{Declared, Enforcement, Kind, Probed};
#[cfg(target_os = "linux")]
use fastgate_queue::machine;

/// Read the host capabilities shown in machine status.
#[cfg(target_os = "linux")]
pub(crate) fn read() -> Vec<Capability> {
    let readings = fastgate_exec::isolation::host::readings(true);
    let io = readings.io.clone();
    let declared = Declared::linux(readings);
    vec![
        containment(&declared),
        io_accounting(io, writes::placed),
        pressure_accounting(
            machine::pressure(std::path::Path::new(machine::MEMORY_PSI), "full")
                .map(|reading| reading.is_some())
                .map_err(|d| d.cause.clone()),
        ),
        write_cap(&declared),
    ]
}

/// The row from whether the host's memory cap comes from systemd user scopes, or why the user
/// manager could not be checked.
#[cfg(target_os = "linux")]
fn containment(declared: &Declared) -> Capability {
    let (state, detail) = match &declared.memory_cap {
        Probed::Known(Enforcement::Kernel) if declared.backend == Kind::Systemd => (
            Switch::On,
            "each run's processes live in a scope of their own, measured by its cgroup".to_owned(),
        ),
        Probed::Known(_) => (
            Switch::Off,
            "no systemd user manager or `busctl`: runs live in process groups, and their \
             CPU and memory are not measured"
                .to_owned(),
        ),
        Probed::Unread(why) => (Switch::Unknown, why.clone()),
    };
    Capability {
        name: "systemd-scopes".into(),
        title: "Runs in systemd user scopes".into(),
        state,
        detail,
        enable: None,
        waits_for: None,
    }
}

/// The row from whether the user manager delegates `io`, or why that could not be read, and
/// whether a person has already put in place what makes it.
#[cfg(target_os = "linux")]
fn io_accounting(delegated: Result<bool, String>, placed: impl FnOnce() -> Placed) -> Capability {
    let off = "the user manager does not expose `io`: measured with the per-tree counter";
    let (mut enable, mut waits_for) = (None, None);
    let (state, detail) = match delegated {
        Ok(true) => (
            Switch::On,
            "measured from the cgroup's `io.stat`".to_owned(),
        ),
        Ok(false) => {
            let detail = match placed() {
                Placed::No => {
                    enable = Some("fastgate doctor --fix io-accounting".to_owned());
                    off.to_owned()
                }
                Placed::Waits => {
                    waits_for = Some(writes::NEXT_START.to_owned());
                    off.to_owned()
                }
                Placed::Stands => {
                    format!("{off}, although fastgate's change of its settings is in place")
                }
            };
            (Switch::Off, detail)
        }
        Err(why) => (Switch::Unknown, why),
    };
    Capability {
        name: "io-accounting".into(),
        title: "Bytes written, from the cgroup".into(),
        enable,
        waits_for,
        state,
        detail,
    }
}

/// The row from whether the kernel keeps memory pressure, or why that could not be read.
#[cfg(target_os = "linux")]
fn pressure_accounting(kept: Result<bool, String>) -> Capability {
    let (state, detail) = match kept {
        Ok(true) => (
            Switch::On,
            "the queue starts nothing while memory is short and its pressure is high".to_owned(),
        ),
        Ok(false) => (
            Switch::Off,
            "the kernel keeps no pressure accounting, so the queue cannot stop on it".to_owned(),
        ),
        Err(why) => (Switch::Unknown, why),
    };
    Capability {
        name: "pressure".into(),
        title: "Memory pressure stop".into(),
        state,
        detail,
        enable: None,
        waits_for: None,
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn read() -> Vec<Capability> {
    let declared = fastgate_exec::isolation::host::declared(true);
    vec![
        memory_cap(&declared),
        Capability {
            name: "db-broker".into(),
            title: "db broker: unsupported".into(),
            state: Switch::Off,
            detail: "This platform needs authenticated local peer identity, migration input watching, and borrower retirement proof before the broker can run.".into(),
            enable: None,
            waits_for: None,
        },
        write_cap(&declared),
    ]
}

/// The row of the memory cap the case supervisor holds off Linux.
#[cfg(any(not(target_os = "linux"), test))]
fn memory_cap(declared: &Declared) -> Capability {
    let (title, state, detail) = match (&declared.memory_cap, declared.backend) {
        (Probed::Known(Enforcement::Kernel), Kind::Job) => (
            "memory cap: enforced",
            Switch::On,
            "A Windows Job Object enforces the declared memory across the worker tree.",
        ),
        (Probed::Known(Enforcement::Policed { .. }), _) => (
            "memory cap: advisory",
            Switch::On,
            "memory cap: advisory. The supervisor samples RSS and attempts to stop the tree at its declared limit.",
        ),
        (Probed::Known(Enforcement::Kernel), _) => (
            "memory cap: enforced",
            Switch::On,
            "The kernel enforces the declared memory across the worker tree.",
        ),
        (Probed::Known(Enforcement::Absent), _) => (
            "memory cap: none",
            Switch::Off,
            "Nothing holds the declared memory on this platform.",
        ),
        (Probed::Unread(_), _) => (
            "memory cap: unknown",
            Switch::Unknown,
            "The memory cap could not be read on this platform.",
        ),
    };
    Capability {
        name: "memory-cap".into(),
        title: title.into(),
        state,
        detail: detail.into(),
        enable: None,
        waits_for: None,
    }
}

/// The row from how the host holds a run's write cap.
fn write_cap(declared: &Declared) -> Capability {
    let (title, state, detail) = match declared.write_cap {
        Probed::Known(Enforcement::Kernel | Enforcement::Policed { .. }) => (
            "write cap: sampled (may miss short-lived reaped children)",
            Switch::On,
            "A run reports enforced after verifying delegated I/O accounting in its own cgroup.",
        ),
        Probed::Unread(_) => (
            "write cap: unknown",
            Switch::Unknown,
            "Process-tree write sampling is unavailable. A capped run requires a readable counter in its own cgroup.",
        ),
        Probed::Known(Enforcement::Absent) => (
            "write cap: unsupported",
            Switch::Off,
            "The Linux write counters are unavailable on this platform.",
        ),
    };
    Capability {
        name: "write-cap".into(),
        title: title.into(),
        state,
        detail: detail.into(),
        enable: None,
        waits_for: None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use fastgate_exec::capabilities::Readings;

    fn row(c: &Capability) -> String {
        let waits = c.waits_for.as_ref().map(|what| format!("waits: {what}"));
        format!(
            "{} | {} | {:?} | {} | {}",
            c.name,
            c.title,
            c.state,
            c.detail,
            c.enable
                .as_ref()
                .or(waits.as_ref())
                .map_or("-", String::as_str)
        )
    }

    /// Every row the status document can show on Linux, word for word, for each reading.
    #[test]
    fn every_linux_capability_row_keeps_its_pinned_words() {
        let host = |manager: Result<bool, String>, sampled: bool| {
            Declared::linux(Readings {
                manager,
                io: Ok(true),
                cpu: Ok(true),
                swap: Ok(true),
                write_sampling: sampled,
            })
        };
        let rows: Vec<String> = [
            containment(&host(Ok(true), true)),
            containment(&host(Ok(false), true)),
            containment(&host(Err("the socket could not be checked".into()), true)),
            io_accounting(Ok(true), || unreachable!()),
            io_accounting(Ok(false), || Placed::No),
            io_accounting(Ok(false), || Placed::Waits),
            io_accounting(Ok(false), || Placed::Stands),
            io_accounting(
                Err("cgroup.controllers could not be read".into()),
                || unreachable!(),
            ),
            pressure_accounting(Ok(true)),
            pressure_accounting(Ok(false)),
            pressure_accounting(Err("/proc/pressure/memory could not be read".into())),
            write_cap(&host(Ok(true), true)),
            write_cap(&host(Ok(true), false)),
            write_cap(&host(Ok(false), true)),
            write_cap(&host(Ok(false), false)),
        ]
        .iter()
        .map(row)
        .collect();
        assert_eq!(
            rows,
            [
                "systemd-scopes | Runs in systemd user scopes | On | each run's processes live in a scope of their own, measured by its cgroup | -",
                "systemd-scopes | Runs in systemd user scopes | Off | no systemd user manager or `busctl`: runs live in process groups, and their CPU and memory are not measured | -",
                "systemd-scopes | Runs in systemd user scopes | Unknown | the socket could not be checked | -",
                "io-accounting | Bytes written, from the cgroup | On | measured from the cgroup's `io.stat` | -",
                "io-accounting | Bytes written, from the cgroup | Off | the user manager does not expose `io`: measured with the per-tree counter | fastgate doctor --fix io-accounting",
                "io-accounting | Bytes written, from the cgroup | Off | the user manager does not expose `io`: measured with the per-tree counter | waits: restart the computer, or log out of every session and in again",
                "io-accounting | Bytes written, from the cgroup | Off | the user manager does not expose `io`: measured with the per-tree counter, although fastgate's change of its settings is in place | -",
                "io-accounting | Bytes written, from the cgroup | Unknown | cgroup.controllers could not be read | -",
                "pressure | Memory pressure stop | On | the queue starts nothing while memory is short and its pressure is high | -",
                "pressure | Memory pressure stop | Off | the kernel keeps no pressure accounting, so the queue cannot stop on it | -",
                "pressure | Memory pressure stop | Unknown | /proc/pressure/memory could not be read | -",
                "write-cap | write cap: sampled (may miss short-lived reaped children) | On | A run reports enforced after verifying delegated I/O accounting in its own cgroup. | -",
                "write-cap | write cap: unknown | Unknown | Process-tree write sampling is unavailable. A capped run requires a readable counter in its own cgroup. | -",
                "write-cap | write cap: sampled (may miss short-lived reaped children) | On | A run reports enforced after verifying delegated I/O accounting in its own cgroup. | -",
                "write-cap | write cap: unknown | Unknown | Process-tree write sampling is unavailable. A capped run requires a readable counter in its own cgroup. | -",
            ]
        );
    }

    /// The rows the backends off Linux show keep their words when built from what they declare.
    #[test]
    fn the_off_linux_rows_keep_their_words() {
        let kernel = Probed::Known(Enforcement::Kernel);
        let job = Declared::job(kernel.clone(), kernel);
        let rows: Vec<String> = [
            memory_cap(&job),
            memory_cap(&Declared::darwin(Ok(1))),
            write_cap(&job),
        ]
        .iter()
        .map(row)
        .collect();
        assert_eq!(
            rows,
            [
                "memory-cap | memory cap: enforced | On | A Windows Job Object enforces the declared memory across the worker tree. | -",
                "memory-cap | memory cap: advisory | On | memory cap: advisory. The supervisor samples RSS and attempts to stop the tree at its declared limit. | -",
                "write-cap | write cap: unsupported | Off | The Linux write counters are unavailable on this platform. | -",
            ]
        );
    }
}
