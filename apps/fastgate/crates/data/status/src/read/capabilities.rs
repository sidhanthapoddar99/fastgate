//! What fastgate can use on this machine, each with its state and the command that turns it on.
//! The views only show these; each change is made by the command named, so an agent without a
//! terminal can make the same change.

use crate::doc::{Capability, Switch};
#[cfg(target_os = "linux")]
use fastgate_queue::machine;

/// Read the host capabilities shown in machine status.
#[cfg(target_os = "linux")]
pub(crate) fn read() -> Vec<Capability> {
    vec![
        containment(),
        io_accounting(),
        pressure_accounting(),
        write_cap(),
    ]
}

#[cfg(target_os = "linux")]
fn containment() -> Capability {
    let (state, detail) = match fastgate_queue::scope::state() {
        Ok(true) => (
            Switch::On,
            "each run's processes live in a scope of their own, measured by its cgroup".to_owned(),
        ),
        Ok(false) => (
            Switch::Off,
            "no systemd user manager or `systemd-run`: runs live in process groups, and their \
             CPU and memory are not measured"
                .to_owned(),
        ),
        Err(why) => (Switch::Unknown, why),
    };
    Capability {
        name: "systemd-scopes".into(),
        title: "Runs in systemd user scopes".into(),
        state,
        detail,
        enable: None,
    }
}

#[cfg(target_os = "linux")]
fn io_accounting() -> Capability {
    let (state, detail) = match fastgate_exec::process::scope::io_state() {
        Ok(true) => (
            Switch::On,
            "measured from the cgroup's `io.stat`".to_owned(),
        ),
        Ok(false) => (
            Switch::Off,
            "the user manager does not expose `io`: measured with the per-tree counter".to_owned(),
        ),
        Err(why) => (Switch::Unknown, why),
    };
    Capability {
        name: "io-accounting".into(),
        title: "Bytes written, from the cgroup".into(),
        enable: (state == Switch::Off).then(|| "fastgate doctor --fix io-accounting".into()),
        state,
        detail,
    }
}

#[cfg(target_os = "linux")]
fn pressure_accounting() -> Capability {
    let (state, detail) = match machine::pressure(std::path::Path::new(machine::MEMORY_PSI), "full")
    {
        Ok(Some(_)) => (
            Switch::On,
            "the queue starts nothing while memory pressure is high".to_owned(),
        ),
        Ok(None) => (
            Switch::Off,
            "the kernel keeps no pressure accounting, so the queue cannot stop on it".to_owned(),
        ),
        Err(d) => (Switch::Unknown, d.cause.clone()),
    };
    Capability {
        name: "pressure".into(),
        title: "Memory pressure stop".into(),
        state,
        detail,
        enable: None,
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn read() -> Vec<Capability> {
    vec![
        Capability {
            name: "memory-cap".into(),
            title: if cfg!(windows) { "memory cap: enforced" } else { "memory cap: advisory" }.into(),
            state: Switch::On,
            detail: if cfg!(windows) {
                "A Windows Job Object enforces the declared memory across the worker tree."
            } else {
                "memory cap: advisory. The supervisor samples RSS and attempts to stop the tree at its declared limit."
            }.into(),
            enable: None,
        },
        Capability {
            name: "db-broker".into(),
            title: "db broker: unsupported".into(),
            state: Switch::Off,
            detail: "This platform needs authenticated local peer identity, migration input watching, and borrower retirement proof before the broker can run.".into(),
            enable: None,
        },
        write_cap(),
    ]
}

fn write_cap() -> Capability {
    #[cfg(target_os = "linux")]
    let (title, state, detail) = if fastgate_exec::process::writes::sampling_available() {
        (
            "write cap: sampled (may miss short-lived reaped children)",
            Switch::On,
            "A run reports enforced after verifying delegated I/O accounting in its own cgroup.",
        )
    } else {
        (
            "write cap: unknown",
            Switch::Unknown,
            "Process-tree write sampling is unavailable. A capped run requires a readable counter in its own cgroup.",
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (title, state, detail) = (
        "write cap: unsupported",
        Switch::Off,
        "The Linux write counters are unavailable on this platform.",
    );
    Capability {
        name: "write-cap".into(),
        title: title.into(),
        state,
        detail: detail.into(),
        enable: None,
    }
}
