//! Where the queue reads the machine's state for a request: the live host, or fixed numbers a
//! test sets.

use crate::machine;
use fastgate_schedule::model::Machine;
use fastgate_schedule::schedule::Live;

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
        let taken = |live: &Live| {
            let slice = live.slice.as_deref();
            slice.and_then(machine::cgroup::taken).unwrap_or(0)
        };
        held_while(leases, taken, || self.machine())
    }
}

/// Does `read`, and says in each of `leases` what `taken` found both before and after it. A run
/// that ended or gave memory back on the way counts for the less of the two, because `read` may
/// have seen that memory free.
fn held_while<T>(leases: &mut [Live], taken: impl Fn(&Live) -> u64, read: impl FnOnce() -> T) -> T {
    for live in leases.iter_mut() {
        live.held = taken(live);
    }
    let out = read();
    for live in leases {
        live.held = live.held.min(taken(live));
    }
    out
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
            let mut leases = [Live {
                lease,
                memory_now: Some(9),
                held: 7,
                promised: None,
                cpu_threads: None,
                remaining_threads: None,
                age_ms: 0,
                grown_ms: None,
                slice: None,
            }];
            let now = Cell::new(before);
            let read = held_while(&mut leases, |_| now.get(), || now.replace(after));
            assert_eq!((read, leases[0].held), (before, held), "{before} {after}");
        }
    }
}
