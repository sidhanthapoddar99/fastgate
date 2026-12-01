//! What fast-gate can use on this machine, each with its state and the command that turns it on.
//! The views only show these; each change is made by the command named, so an agent without a
//! terminal can make the same change.

use crate::doc::{Capability, Switch};
use fast_gate_queue::machine;

/// Every capability, read now. The tracer check starts a process, so callers read this rarely.
pub fn read() -> Vec<Capability> {
    vec![
        containment(),
        io_accounting(),
        pressure_accounting(),
        tracer(),
    ]
}

fn containment() -> Capability {
    let (state, detail) = match fast_gate_queue::scope::state() {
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

fn io_accounting() -> Capability {
    let (state, detail) = match fast_gate_process::process::scope::io_state() {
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
        enable: (state == Switch::Off).then(|| "fast-gate doctor --fix io-accounting".into()),
        state,
        detail,
    }
}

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

fn tracer() -> Capability {
    let (state, detail) = match fast_gate_observe::tracer_supported() {
        Ok(true) => (
            Switch::On,
            "inputs are recorded, so results can be reused".to_owned(),
        ),
        Ok(false) => (
            Switch::Off,
            format!(
                "{} is missing or not version 7.0, so no result can be reused; install strace \
                 7.0 there",
                fast_gate_observe::TRACER
            ),
        ),
        Err(why) => (Switch::Unknown, format!("the tracer check failed: {why}")),
    };
    Capability {
        name: "tracer".into(),
        title: "Observed inputs (strace)".into(),
        enable: None,
        state,
        detail,
    }
}
