//! What this host's isolation backend can enforce and measure, row by row, as `doctor` shows it:
//! each declared capability with its level, what it is read from and what it means for a run,
//! then the host signals the queue reads. Every row comes from the host's declared set, which
//! is read from its probes, so a probe that failed shows as unknown with its reason.

use fastgate_exec::capabilities::{
    CapEvidence, Declared, Enforcement, Escape, Kind, Measure, OwnerDeath, PeakKind, Probed, Proof,
    Reach,
};
use fastgate_queue::signals::{HostSignals, Signal};
use serde::Serialize;
use std::fmt::Write;

/// The `isolation` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Block {
    backend: &'static str,
    rows: Vec<Row>,
}

/// One capability or host signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Row {
    name: &'static str,
    level: String,
    basis: Option<String>,
    effect: String,
}

impl Row {
    fn new(name: &'static str, level: &str, basis: Option<String>, effect: &str) -> Self {
        Self {
            name,
            level: level.to_owned(),
            basis,
            effect: effect.to_owned(),
        }
    }
}

impl Block {
    /// The block for a host that declares `declared` and reads `signals`.
    pub(super) fn of(declared: &Declared, signals: &HostSignals) -> Self {
        let mut rows = Vec::new();
        rows.extend(limits(declared));
        rows.extend(stops(declared));
        rows.extend(lifecycle(declared));
        rows.extend(measures(declared));
        rows.push(cap_evidence(declared.cap_evidence));
        rows.extend(host(signals));
        Self {
            backend: declared.backend.name(),
            rows,
        }
    }

    /// The block as `doctor`'s text: a heading, then one line per row.
    pub(super) fn text(&self) -> String {
        let mut text = format!("Isolation: {}\n", self.backend);
        for row in &self.rows {
            let basis = row
                .basis
                .as_ref()
                .map(|basis| format!(" ({basis})"))
                .unwrap_or_default();
            let _ = writeln!(
                text,
                "  {}: {}{basis} · {}",
                row.name, row.level, row.effect
            );
        }
        text
    }
}

/// The limits a run's unit can hold.
fn limits(declared: &Declared) -> [Row; 5] {
    let backend = declared.backend;
    [
        memory_cap(declared),
        limit(
            "memory-soft",
            &declared.memory_soft,
            Some(basis(backend, "memory.high", "")),
            "the gate's work is slowed by reclaim before its cap acts",
            "nothing slows the gate's work before its memory limit acts",
        ),
        limit(
            "swap-off",
            &declared.swap_off,
            Some(basis(backend, "memory.swap.max", "")),
            "a run cannot swap",
            swap_absent(backend),
        ),
        limit(
            "cpu-weight",
            &declared.cpu_weight,
            Some(basis(backend, "cpu.weight", "CPU rate weight")),
            "an edit run gets more CPU than a suite run when the machine is busy",
            "every run competes for CPU alike",
        ),
        limit(
            "write-cap",
            &declared.write_cap,
            Some("the launcher reads the tree's write counter".to_owned()),
            "a run past its write cap is stopped",
            "nothing limits a run's writes here, so a write cap is refused",
        ),
    ]
}

/// What happens to a run where nothing can turn its swap off. A `systemd` run slice is made only
/// once its swap reads off, so there a guarded run is refused, and a run with the guard off starts
/// only where swap is shown off already: no run swaps, and saying it can would be wrong.
fn swap_absent(backend: Kind) -> &'static str {
    match backend {
        Kind::Systemd => {
            "a guarded run is refused, because its slice cannot turn swap off; a run with the \
             guard off starts only where swap is already off"
        }
        Kind::Group | Kind::Job | Kind::Darwin => "a run can swap",
    }
}

/// The host signals the queue reads.
fn host(signals: &HostSignals) -> [Row; 2] {
    [
        signal(
            "pressure",
            &signals.pressure,
            "the queue starts nothing while memory pressure is high",
            "the status view shows it, but the queue cannot pause on memory pressure",
            "the queue cannot pause on memory pressure",
        ),
        signal(
            "load",
            &signals.load,
            "a report says when the machine was over-full",
            "the status view shows it, but a report cannot say whether the machine was over-full",
            "a report cannot say whether the machine was over-full",
        ),
    ]
}

/// What a limit of `backend` is held by: the run slice's `file` under systemd, the run Job's
/// `job` setting on Windows.
fn basis(backend: Kind, file: &str, job: &str) -> String {
    match backend {
        Kind::Job if !job.is_empty() => format!("the run Job's {job}"),
        _ => format!("the run slice's {file}"),
    }
}

fn memory_cap(declared: &Declared) -> Row {
    let kernel = match declared.backend {
        Kind::Job => "an allocation over the cap fails inside the tool",
        _ => "a run over its cap is reclaimed, then killed by the kernel",
    };
    let basis = match (&declared.memory_cap, declared.backend) {
        (Probed::Known(Enforcement::Kernel), Kind::Job) => "the run Job's commit limit".to_owned(),
        (Probed::Known(Enforcement::Kernel), _) => "the run slice's memory.max".to_owned(),
        (Probed::Known(Enforcement::Policed { every }), _) => format!(
            "summed {} every {} ms",
            peak_words(declared.peak.1),
            every.as_millis()
        ),
        _ => String::new(),
    };
    limit(
        "memory-cap",
        &declared.memory_cap,
        Some(basis),
        kernel,
        "a run's memory is not limited",
    )
}

/// A limit's row: `held` when the kernel or fastgate holds it, `absent` when nothing does. A
/// policed limit says that fastgate measures and stops, never that it is capped.
fn limit(
    name: &'static str,
    probed: &Probed<Enforcement>,
    basis: Option<String>,
    held: &str,
    absent: &str,
) -> Row {
    match probed {
        Probed::Known(Enforcement::Kernel) => Row::new(name, "kernel", basis, held),
        Probed::Known(Enforcement::Policed { .. }) => Row::new(
            name,
            "policed",
            basis,
            match name {
                "memory-cap" => {
                    "a run over its budget is killed by fastgate; it can overshoot by one sample \
                     interval"
                }
                _ => held,
            },
        ),
        Probed::Known(Enforcement::Absent) => Row::new(name, "absent", None, absent),
        Probed::Unread(why) => unknown(name, why),
    }
}

/// A row whose level could not be read, with the reason.
fn unknown(name: &'static str, why: &str) -> Row {
    Row::new(
        name,
        "unknown",
        None,
        &format!("it could not be read: {why}"),
    )
}

/// A row with no basis, from its level and effect.
fn plain(name: &'static str, (level, effect): (&str, &str)) -> Row {
    Row::new(name, level, None, effect)
}

/// How a run's tree is stopped and what can leave it.
fn stops(declared: &Declared) -> [Row; 3] {
    let held_by = match declared.backend {
        Kind::Systemd => "the slice's cgroup",
        Kind::Group => "the process group, under a subreaper",
        Kind::Job => "the Job Object",
        Kind::Darwin => "session, group and parent links",
    };
    let (level, effect) = match declared.escape {
        Escape::BrokerOnly => (
            "broker-only",
            "only work handed to a service outside the unit can outlive a cancel",
        ),
        Escape::SetsidPossible => (
            "setsid-possible",
            "a process that leaves its group before it is seen can outlive a cancel",
        ),
    };
    [
        plain(
            "polite-stop",
            if declared.polite_stop {
                (
                    "available",
                    "a cancel asks the tree to end before it kills it",
                )
            } else {
                ("absent", "a cancel kills the tree at once")
            },
        ),
        plain(
            "kill",
            match declared.kill {
                Reach::Unit => ("unit", "a hard stop ends every process in the unit"),
                Reach::Tracked => ("tracked", "a hard stop ends every member fastgate has seen"),
            },
        ),
        Row::new("escape", level, Some(held_by.to_owned()), effect),
    ]
}

/// What happens to a run's tree when its launcher dies, how it is shown gone, and whether
/// targets run side by side.
fn lifecycle(declared: &Declared) -> [Row; 3] {
    let owner_death = match declared.owner_death {
        OwnerDeath::KernelKill => (
            "kernel-kill",
            "the kernel ends the tree when its launcher dies",
        ),
        OwnerDeath::Sweep => (
            "sweep",
            "the next admission ends the tree once its launcher is proved dead",
        ),
        OwnerDeath::RunsOn => (
            "runs-on",
            "the tree runs on until it ends, keeping its room",
        ),
    };
    let retirement = match declared.retirement {
        Proof::Kernel => ("kernel", "the kernel shows the unit empty"),
        Proof::Observed => (
            "observed",
            "fastgate shows the unit empty once every member it saw is gone",
        ),
    };
    let parallel = if declared.parallel {
        ("yes", "targets run side by side, each in its own unit")
    } else {
        ("no", "targets run one at a time")
    };
    [
        plain("owner-death", owner_death),
        plain("retirement", retirement),
        plain("parallel", parallel),
    ]
}

/// What a run's report can measure.
fn measures(declared: &Declared) -> [Row; 3] {
    let (peak, kind) = declared.peak;
    let peak = measure(
        "peak",
        peak,
        Some(peak_words(kind).to_owned()),
        "the memory peak",
    );
    let cpu = measure("cpu-time", declared.cpu_time, None, "the CPU time");
    let writes = match &declared.writes {
        Probed::Known(writes) => {
            let basis = match writes {
                Measure::Exact => "the cgroup's io.stat",
                _ => "the per-tree write counter",
            };
            measure(
                "writes",
                *writes,
                Some(basis.to_owned()),
                "the bytes written",
            )
        }
        Probed::Unread(why) => unknown("writes", why),
    };
    [peak, cpu, writes]
}

/// How a memory limit's action on a unit is known.
fn cap_evidence(evidence: CapEvidence) -> Row {
    let (level, effect) = match evidence {
        CapEvidence::KernelEvents => (
            "kernel-events",
            "the kernel counts the processes it killed at the cap",
        ),
        CapEvidence::Inferred => (
            "inferred",
            "a target that ran while the run's cap was reached is noted, not which process met it",
        ),
        CapEvidence::OwnKill => ("own-kill", "fastgate records each kill it made"),
        CapEvidence::Absent => (
            "absent",
            "fastgate cannot tell whether a memory limit acted",
        ),
    };
    Row::new("cap-evidence", level, None, effect)
}

fn measure(name: &'static str, measure: Measure, basis: Option<String>, what: &str) -> Row {
    match measure {
        Measure::Exact => Row::new(name, "exact", basis, &format!("{what}: measured")),
        Measure::LowerBound => Row::new(
            name,
            "lower-bound",
            basis,
            &format!("{what}: at least the number shown"),
        ),
        Measure::Absent => Row::new(name, "absent", None, &format!("{what}: not measured")),
    }
}

fn peak_words(kind: PeakKind) -> &'static str {
    match kind {
        PeakKind::ChargedPages => "charged pages",
        PeakKind::Commit => "commit",
        PeakKind::Footprint => "phys_footprint",
        PeakKind::Resident => "resident memory",
    }
}

/// A host signal's row: `read` when a decision or a report uses it, `shown` when only the status
/// view does, `absent` when the host keeps none.
fn signal(name: &'static str, signal: &Signal, read: &str, shown: &str, absent: &str) -> Row {
    match signal {
        Signal::Read { basis } => Row::new(name, "read", Some((*basis).to_owned()), read),
        Signal::Shown { basis } => Row::new(name, "shown", Some((*basis).to_owned()), shown),
        Signal::Absent => Row::new(name, "absent", None, absent),
        Signal::Unread(why) => unknown(name, why),
    }
}

// The tests render every platform's profile through the fake backend, which runs on Linux.
#[cfg(all(test, target_os = "linux"))]
mod tests;
