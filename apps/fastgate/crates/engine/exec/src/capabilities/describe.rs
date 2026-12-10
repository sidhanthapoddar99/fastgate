//! The words a report gives for limits that did not hold as fully as the kernel would hold them.

use super::{Applied, Escape, Limit, NotApplied, PeakKind, Proof};
use fastgate_base::format;
use serde::Serialize;

/// A run's `limits` object and the one text line before its verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Described {
    pub memory: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_bytes: Option<u64>,
    pub swap_off: &'static str,
    pub cpu_weight: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polite_stop: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escape: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escaped: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retirement: Option<&'static str>,
    /// The text line, which a report's text gives before its verdict.
    #[serde(rename = "text")]
    pub line: String,
}

/// What a unit showed about how it held and ended its work, read from the unit while and after
/// the work ran. A report reads this and the limits read back, never what the host declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// What the unit's memory peak counted.
    pub peak: PeakKind,
    /// Whether a polite stop could be sent to the unit.
    pub polite_stop: bool,
    /// What could leave the unit's tree.
    pub escape: Escape,
    /// How the unit's retirement was proved.
    pub retirement: Proof,
    /// How a memory limit acted on the unit, as far as the unit showed it.
    pub cap: CapEvent,
    /// Processes seen leaving the unit's group, which a backend that tracks members still ended.
    pub escaped: u32,
}

/// How a memory limit acted on a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapEvent {
    None,
    /// The kernel killed this many of the unit's processes at its cap.
    KernelKill {
        count: u64,
    },
    /// The run's cap was reached while this unit ran; it is not known which process met it.
    ReachedDuring {
        bytes: u64,
    },
    /// fastgate killed the unit after sampling `sampled` bytes over its `budget`.
    Policed {
        sampled: u64,
        budget: u64,
    },
    /// It could not be read, and why.
    Unknown(String),
}

/// What a report says about `applied`, with the unit's `evidence` when it was read, or `None`
/// when every asked limit is held by the kernel, so nothing was degraded. The write cap is left
/// out: the launcher polices it on every host that accepts one, and its report already names its
/// source.
pub fn describe(applied: &Applied, evidence: Option<&Evidence>) -> Option<Described> {
    if ![
        degraded(&applied.memory),
        degraded(&applied.memory_soft),
        degraded(&applied.swap_off),
        degraded(&applied.cpu_weight),
    ]
    .contains(&true)
    {
        return None;
    }
    let (every_ms, budget_bytes) = match &applied.memory {
        Limit::Policed { value, every } => (Some(millis(*every)), Some(*value)),
        _ => (None, None),
    };
    Some(Described {
        memory: level(&applied.memory),
        memory_kind: evidence
            .filter(|_| matches!(applied.memory, Limit::Kernel(_)))
            .map(|seen| kind(seen.peak)),
        every_ms,
        budget_bytes,
        swap_off: level(&applied.swap_off),
        cpu_weight: level(&applied.cpu_weight),
        polite_stop: evidence.filter(|seen| !seen.polite_stop).map(|_| "absent"),
        escape: evidence.map(|seen| match seen.escape {
            Escape::BrokerOnly => "broker-only",
            Escape::SetsidPossible => "setsid-possible",
        }),
        escaped: evidence
            .filter(|seen| seen.escape == Escape::SetsidPossible)
            .map(|seen| seen.escaped),
        retirement: evidence
            .filter(|seen| seen.retirement == Proof::Observed)
            .map(|_| "observed"),
        line: line(applied, evidence),
    })
}

/// The note a report gives a target whose unit a memory limit acted on, read from the unit's
/// evidence, or `None` when no limit acted.
pub fn memory_note(evidence: &Evidence) -> Option<String> {
    match &evidence.cap {
        CapEvent::None => None,
        CapEvent::KernelKill { count } => Some(format!(
            "the kernel killed {count} process(es) at the memory cap"
        )),
        CapEvent::ReachedDuring { .. } => {
            Some("the run's commit cap was reached while this target ran".into())
        }
        CapEvent::Policed { sampled, budget } => Some(format!(
            "killed by fastgate: sampled {} {} > budget {}",
            kind(evidence.peak),
            format::bytes(*sampled),
            format::bytes(*budget)
        )),
        CapEvent::Unknown(why) => Some(format!(
            "whether a memory limit acted on this target is unknown: {why}"
        )),
    }
}

fn degraded<T>(limit: &Limit<T>) -> bool {
    matches!(limit, Limit::Policed { .. } | Limit::NotApplied { .. })
}

fn level<T>(limit: &Limit<T>) -> &'static str {
    match limit {
        Limit::NotAsked => "not-asked",
        Limit::Kernel(_) => "kernel",
        Limit::Policed { .. } => "policed",
        Limit::NotApplied { why, .. } => match why {
            NotApplied::HostLacks => "absent",
            NotApplied::Refused { .. } => "refused",
            NotApplied::Unverified { .. } => "unverified",
        },
    }
}

fn kind(peak: PeakKind) -> &'static str {
    match peak {
        PeakKind::ChargedPages => "charged pages",
        PeakKind::Commit => "commit",
        PeakKind::Footprint => "footprint",
        PeakKind::Resident => "resident",
    }
}

fn millis(every: std::time::Duration) -> u64 {
    u64::try_from(every.as_millis()).unwrap_or(u64::MAX)
}

/// The text line: each limit that was asked, then how a stop and an escape behave.
fn line(applied: &Applied, evidence: Option<&Evidence>) -> String {
    let mut parts = Vec::new();
    match &applied.memory {
        Limit::NotAsked => {}
        Limit::Kernel(bytes) => parts.push(match evidence {
            Some(seen) => format!(
                "memory capped by the kernel at {} of {}",
                format::bytes(*bytes),
                kind(seen.peak)
            ),
            None => format!("memory capped by the kernel at {}", format::bytes(*bytes)),
        }),
        Limit::Policed { value, every } => parts.push(format!(
            "memory budget {} enforced by measuring and killing every {} ms",
            format::bytes(*value),
            millis(*every)
        )),
        Limit::NotApplied { why, .. } => parts.push(not_applied("memory cap", why)),
    }
    if let Limit::NotApplied { why, .. } = &applied.memory_soft {
        parts.push(match why {
            // A policed budget is not a cap, so its words never call it one.
            NotApplied::HostLacks => match applied.memory {
                Limit::Policed { .. } => {
                    "the gate's memory high line is not available here; only the budget applies"
                        .into()
                }
                _ => {
                    "the gate's memory high line is not available here; only the cap applies".into()
                }
            },
            why => not_applied("memory high line", why),
        });
    }
    if uncontrolled(&applied.swap_off) && uncontrolled(&applied.cpu_weight) {
        parts.push("swap and CPU not controlled".into());
    } else {
        swap_and_cpu(applied, &mut parts);
    }
    if evidence.is_some_and(|seen| !seen.polite_stop) {
        parts.push("stopped by kill only".into());
    }
    if evidence.is_some_and(|seen| seen.escape == Escape::SetsidPossible) {
        parts.push("processes that leave their group are tracked, not contained".into());
    }
    format!("limits: {}", parts.join("; "))
}

/// Whether the host has no way to hold `limit`.
fn uncontrolled<T>(limit: &Limit<T>) -> bool {
    matches!(
        limit,
        Limit::NotApplied {
            why: NotApplied::HostLacks,
            ..
        }
    )
}

fn swap_and_cpu(applied: &Applied, parts: &mut Vec<String>) {
    match &applied.swap_off {
        Limit::NotAsked => {}
        Limit::Kernel(()) => parts.push("swap off".into()),
        Limit::Policed { .. } => parts.push("swap off, policed".into()),
        Limit::NotApplied {
            why: NotApplied::HostLacks,
            ..
        } => parts.push("swap not controlled".into()),
        Limit::NotApplied { why, .. } => parts.push(not_applied("swap off", why)),
    }
    match &applied.cpu_weight {
        Limit::NotAsked => {}
        Limit::Kernel(_) => parts.push("CPU weight applied".into()),
        Limit::Policed { .. } => parts.push("CPU weight policed".into()),
        Limit::NotApplied {
            why: NotApplied::HostLacks,
            ..
        } => parts.push("CPU not controlled".into()),
        Limit::NotApplied { why, .. } => parts.push(not_applied("CPU weight", why)),
    }
}

fn not_applied(what: &str, why: &NotApplied) -> String {
    match why {
        NotApplied::HostLacks => format!("{what} not available here"),
        NotApplied::Refused { os } => format!("{what} refused by the OS: {os}"),
        NotApplied::Unverified { why } => format!("{what} unverified: {why}"),
    }
}

#[cfg(test)]
mod tests;
