//! The cores that one run and the whole machine keep busy, for a run that starts more work while
//! some are idle.

use super::{EVERY_MS, MIN_MS, Reading, SHORT_WINDOW, host_threads, lease_rate, reading_with};
use crate::Probe;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// The run's own counter in a reading.
const RUN: &str = "run";

/// The cores kept busy since the look before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Busy {
    /// By the programs in the run's slice.
    pub run: f64,
    /// By every program, such as a server that the run's tests ask.
    pub machine: f64,
}

/// One run's looks at the cores.
pub struct Cores {
    /// The threads that all runs of the machine share.
    pub usual: u32,
    reads: Reads,
}

enum Reads {
    /// The machine's counters and those of the run's slice.
    Live(PathBuf, Option<Reading>),
    /// What a fixed machine says at each look.
    Fixed(Busy),
}

impl crate::Lease {
    /// `None` where the run has no slice, because its own programs then have no counter.
    pub fn cores(&self) -> Option<Cores> {
        let probe = Probe::configured();
        let machine = probe.read().ok()?;
        Some(Cores {
            usual: self.record().ticket.policy.budget(&machine).threads,
            reads: match probe {
                Probe::Live => Reads::Live(self.enclosing_slice().ok()??, None),
                Probe::Fixed(_) => Reads::Fixed(fixed()?),
            },
        })
    }
}

/// On a fixed machine `FG_TEST_BUSY_CORES` says how many cores each look finds busy, by the run and
/// by every program. Without it nothing is measured there.
fn fixed() -> Option<Busy> {
    let busy = std::env::var("FG_TEST_BUSY_CORES").ok()?;
    let (run, machine) = busy.split_once(' ')?;
    Some(Busy {
        run: run.parse().ok()?,
        machine: machine.parse().ok()?,
    })
}

impl Cores {
    /// The time from one look to the next.
    pub const EVERY: Duration = SHORT_WINDOW;

    /// Only Linux has a runner slice. Elsewhere, including macOS, growth
    /// continues to use the original charges alone.
    pub fn held(&self) -> Option<u64> {
        let Reads::Live(slice, _) = &self.reads else {
            return None;
        };
        crate::machine::cgroup::held(slice)
    }

    /// The cores kept busy since the look before this one. `None` when there was none, when it is too
    /// long ago to speak for now, or when a counter is missing or did not run on.
    pub fn look(&mut self) -> Option<Busy> {
        let (slice, last) = match &mut self.reads {
            Reads::Live(slice, last) => (slice, last),
            Reads::Fixed(busy) => return Some(*busy),
        };
        let used = || crate::machine::cpu_usage(slice);
        let counters = || BTreeMap::from_iter(used().map(|used| (RUN.to_owned(), used)));
        let now = reading_with(counters, crate::machine::affinity::own())
            .ok()
            .map(|(now, _)| now);
        let before = std::mem::replace(last, now);
        between(&before?, last.as_ref()?)
    }
}

pub(super) fn between(from: &Reading, to: &Reading) -> Option<Busy> {
    let passed = to.boot_ms.checked_sub(from.boot_ms)?;
    if !(MIN_MS..=2 * EVERY_MS).contains(&passed) {
        return None;
    }
    Some(Busy {
        run: lease_rate(from, to, RUN)?,
        machine: host_threads(from, to)?,
    })
}
