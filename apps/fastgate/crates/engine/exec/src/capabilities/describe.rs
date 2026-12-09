//! The words a report gives for limits that did not hold as fully as the kernel would hold them.

use super::{Applied, Declared, Escape, Limit, NotApplied, PeakKind, Proof};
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
    pub escape: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retirement: Option<&'static str>,
    #[serde(skip)]
    pub line: String,
}

/// What a report says about `applied` on a host that declares `declared`, or `None` when every
/// asked limit is held by the kernel, so nothing was degraded. The write cap is left out: the
/// launcher polices it on every host that accepts one, and its report already names its source.
pub fn describe(declared: &Declared, applied: &Applied) -> Option<Described> {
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
        memory_kind: matches!(applied.memory, Limit::Kernel(_)).then(|| kind(declared.peak.1)),
        every_ms,
        budget_bytes,
        swap_off: level(&applied.swap_off),
        cpu_weight: level(&applied.cpu_weight),
        polite_stop: (!declared.polite_stop).then_some("absent"),
        escape: match declared.escape {
            Escape::BrokerOnly => "broker-only",
            Escape::SetsidPossible => "setsid-possible",
        },
        retirement: (declared.retirement == Proof::Observed).then_some("observed"),
        line: line(declared, applied),
    })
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
    }
}

fn millis(every: std::time::Duration) -> u64 {
    u64::try_from(every.as_millis()).unwrap_or(u64::MAX)
}

/// The text line: each limit that was asked, then how a stop and an escape behave.
fn line(declared: &Declared, applied: &Applied) -> String {
    let mut parts = Vec::new();
    match &applied.memory {
        Limit::NotAsked => {}
        Limit::Kernel(bytes) => parts.push(format!(
            "memory capped by the kernel at {} of {}",
            format::bytes(*bytes),
            kind(declared.peak.1)
        )),
        Limit::Policed { value, every } => parts.push(format!(
            "memory budget {} enforced by measuring and killing every {} ms",
            format::bytes(*value),
            millis(*every)
        )),
        Limit::NotApplied { why, .. } => parts.push(not_applied("memory cap", why)),
    }
    if let Limit::NotApplied { why, .. } = &applied.memory_soft {
        parts.push(match why {
            NotApplied::HostLacks => {
                "the gate's memory high line is not available here; only the cap applies".into()
            }
            why => not_applied("memory high line", why),
        });
    }
    if uncontrolled(&applied.swap_off) && uncontrolled(&applied.cpu_weight) {
        parts.push("swap and CPU not controlled".into());
    } else {
        swap_and_cpu(applied, &mut parts);
    }
    if !declared.polite_stop {
        parts.push("stopped by kill only".into());
    }
    if declared.escape == Escape::SetsidPossible {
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
