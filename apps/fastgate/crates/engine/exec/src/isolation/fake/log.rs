//! The calls a fake backend answered in this process, in order, so a test can check that a unit
//! is recorded before its work is let run and stopped before its room is given back.

use std::sync::Mutex;

/// One call a fake backend answered, with the unit it was about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    Create(u64),
    Record(u64),
    Spawn(u64),
    /// A producer home's producer exists in the unit.
    ProducerStart(u64),
    /// The queue's final handoff authorized a producer's workload.
    Authorize(u64),
    Release(u64),
    /// A producer home ended the unit's processes.
    Kill(u64),
    Stop(u64),
    /// A process that has only the unit's name ended its tree after its supervisor died.
    Sweep(u64),
    Retire(u64),
    Evidence(u64),
}

static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

pub(crate) fn push(call: Call) {
    CALLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(call);
}

/// Every call answered so far in this process about unit `id`.
pub fn calls(id: u64) -> Vec<Call> {
    CALLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .copied()
        .filter(|call| call.unit() == id)
        .collect()
}

impl Call {
    pub const fn unit(self) -> u64 {
        match self {
            Self::Create(id)
            | Self::Record(id)
            | Self::Spawn(id)
            | Self::ProducerStart(id)
            | Self::Authorize(id)
            | Self::Release(id)
            | Self::Kill(id)
            | Self::Stop(id)
            | Self::Sweep(id)
            | Self::Retire(id)
            | Self::Evidence(id) => id,
        }
    }
}
