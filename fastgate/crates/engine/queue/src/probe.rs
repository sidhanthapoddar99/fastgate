//! Where the queue reads the machine's state for a request: the live host, or fixed numbers a
//! test sets.

use crate::machine;
use fastgate_schedule::model::Machine;
use fastgate_schedule::schedule::Live;
use std::path::Path;

/// Opt in to fixed capacity for a private test queue.
pub const FIXED_QUEUE_CAPACITY_ENV: &str = "FG_TEST_FIXED_QUEUE_CAPACITY";

/// Where the queue reads the machine's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// Read the host at each check.
    Live,
    /// Fixed capacity for a test that must not depend on live machine load.
    Fixed(Machine),
}

#[cfg(test)]
thread_local! {
    /// How many times this thread read the machine.
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Probe {
    pub(crate) fn read(&self) -> fastgate_diag::Result<Machine> {
        #[cfg(test)]
        READS.with(|r| r.set(r.get() + 1));
        match self {
            Self::Live => machine::probe(),
            Self::Fixed(machine) => Ok(machine.clone()),
        }
    }

    pub(crate) fn own_threads(&self, machine: &Machine) -> fastgate_diag::Result<u32> {
        match self {
            Self::Live => machine::own_threads(),
            Self::Fixed(_) => Ok(machine.threads),
        }
    }
}

impl crate::Queue {
    /// The machine's state now.
    pub fn machine(&self) -> fastgate_diag::Result<Machine> {
        self.probe.read()
    }

    /// The machine's state now, and in each of `leases` what its programs held all the while it was
    /// read.
    pub(crate) fn machine_beside(&self, leases: &mut [Live]) -> fastgate_diag::Result<Machine> {
        let (machine, held) = held_while(leases, machine::cgroup::taken, || self.machine());
        for (live, held) in leases.iter_mut().zip(held) {
            live.held = held;
        }
        machine
    }
}

/// Does `read`, and says for the slice of each of `leases` what `of` found both before and after it.
/// A run that ended or gave memory back on the way counts for the less of the two, because `read` may
/// have seen that memory free. One without a slice counts for nothing.
pub(crate) fn held_while<T>(
    leases: &[Live],
    of: impl Fn(&Path) -> Option<u64>,
    read: impl FnOnce() -> T,
) -> (T, Vec<u64>) {
    let look = |live: &Live| live.slice.as_deref().and_then(&of).unwrap_or(0);
    let before: Vec<_> = leases.iter().map(look).collect();
    let out = read();
    let both = leases.iter().zip(before);
    (
        out,
        both.map(|(live, before)| before.min(look(live))).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::model::{Lease, Ticket};
    use std::cell::Cell;

    /// Memory that a run held only before or only after the machine was read can be part of what the
    /// machine had free, so it is no credit.
    #[test]
    fn a_run_counts_for_what_it_held_before_and_after_the_machine_was_read() {
        for (before, after, held) in [(9, 9, 9), (9, 2, 2), (2, 9, 2), (9, 0, 0), (0, 9, 0)] {
            let lease = Lease::fixture(Ticket::fixture("run", 1, 1 << 30), 1);
            let leases = [Live {
                lease,
                memory_now: Some(9),
                held: 7,
                in_limits: 0,
                promised: None,
                cpu_threads: None,
                remaining_threads: None,
                age_ms: 0,
                grown_ms: None,
                slice: Some("run.slice".into()),
            }];
            let now = Cell::new(before);
            let read = held_while(&leases, |_| Some(now.get()), || now.replace(after));
            assert_eq!(read, (before, vec![held]), "{before} {after}");
        }
    }
}
