//! The macOS backend: a lease's unit is a session its launcher leads, and a target's or a case's
//! unit is a process group inside it. No kernel holds such a tree, so fastgate holds it itself:
//! a tracker finds each member as it forks and in a scan once a second, a ledger on disk names
//! every member seen, a policer measures the members' memory footprint and kills the largest
//! target over the budget, a census shows the tree empty, and a stop freezes every member before it
//! kills them, so no member can fork past the kill.
//!
//! The rules read processes through the [`source::ProcSource`] seam, so they run and are tested
//! on Linux over `/proc` too. Only the calls that read a process or watch its forks are macOS code.

use crate::capabilities::{Applied, Declared, Enforcement, Limit, NotApplied, Probed};
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::weight;

pub mod census;
pub mod group;
pub mod ledger;
pub mod policer;
// The macOS producer home runs its producers here; Linux builds it only to test its rules.
#[cfg(any(target_os = "macos", test))]
pub(crate) mod producer;
pub mod source;
pub mod stop;
pub mod tracker;
pub mod watch;

#[cfg(target_os = "macos")]
pub(crate) mod backend;
#[cfg(target_os = "macos")]
mod events;
#[cfg(target_os = "macos")]
pub(crate) mod held;

#[cfg(target_os = "macos")]
pub use held::{Held, Running};

/// The macOS backend. It keeps no state of its own: every session it acts on is named by a unit or
/// a record.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driver;

/// How often the policer samples the members' memory footprint.
pub const SAMPLE_EVERY: std::time::Duration = crate::capabilities::MACOS_SAMPLE_EVERY;

/// How often the tracker scans every process of the user for members its fork events missed.
pub const SCAN_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// What a unit made for `spec` holds on a host that declares `declared`: a memory budget is
/// policed at the sampling interval when the host can read footprints, and nothing else a spec can
/// ask for is held by a session or a process group.
pub fn applied(spec: &UnitSpec, declared: &Declared) -> Applied {
    let memory = match (spec.memory, &declared.memory_cap) {
        (None, _) => Limit::NotAsked,
        (Some(value), Probed::Known(Enforcement::Policed { every })) => Limit::Policed {
            value,
            every: *every,
        },
        (Some(asked), Probed::Unread(why)) => Limit::NotApplied {
            asked,
            why: NotApplied::Unverified { why: why.clone() },
        },
        (Some(asked), Probed::Known(_)) => lacks(Some(asked)),
    };
    Applied {
        memory,
        memory_soft: lacks(spec.memory_soft),
        swap_off: lacks(spec.swap_off.then_some(())),
        cpu_weight: lacks(
            spec.cpu
                .map(|class| u16::try_from(weight(class)).unwrap_or(u16::MAX)),
        ),
        write_cap: Limit::NotAsked,
    }
}

/// An asked value no session or process group can hold.
fn lacks<T>(asked: Option<T>) -> Limit<T> {
    match asked {
        Some(asked) => Limit::NotApplied {
            asked,
            why: NotApplied::HostLacks,
        },
        None => Limit::NotAsked,
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests;
#[cfg(test)]
mod tests;
