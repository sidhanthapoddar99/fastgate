//! Where the queue reads the machine's state for a request: the live host, or fixed numbers a
//! test sets.

use crate::machine;
use fastgate_schedule::model::Machine;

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
}
