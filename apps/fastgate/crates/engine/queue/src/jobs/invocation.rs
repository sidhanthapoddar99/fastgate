//! The durable close fence shared by every job in one invocation.

use fastgate_base::RunId;
use fastgate_schedule::model::Registration;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Invocation {
    pub registration: Registration,
    pub boot: String,
    pub coordinator: (u32, u64),
    pub checkout: PathBuf,
    pub checkout_identity: (u64, u64),
    phase: Phase,
    jobs: BTreeSet<RunId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "detail", rename_all = "kebab-case")]
pub(crate) enum Phase {
    Open,
    Closing(Close),
    Drained,
}

pub(crate) enum Move {
    Close(Close),
    Drained,
}

/// Why the invocation no longer authorizes work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", content = "detail", rename_all = "kebab-case")]
pub(crate) enum Close {
    Stop(String),
    CoordinatorLost,
    FailFast(Registration),
}

impl Invocation {
    pub(crate) fn phase(&self) -> &Phase {
        &self.phase
    }

    pub(crate) fn jobs(&self) -> &BTreeSet<RunId> {
        &self.jobs
    }

    pub(crate) fn stops(&self, job: &Registration) -> bool {
        match &self.phase {
            Phase::Open => false,
            Phase::Closing(Close::FailFast(trigger)) => trigger != job,
            Phase::Closing(_) | Phase::Drained => true,
        }
    }

    /// Returns whether the ledger changed.
    pub(crate) fn advance(&mut self, event: Move) -> bool {
        let next = match (&self.phase, event) {
            (Phase::Open, Move::Close(cause)) => Phase::Closing(cause),
            (
                Phase::Closing(Close::FailFast(_)),
                Move::Close(cause @ (Close::Stop(_) | Close::CoordinatorLost)),
            ) => Phase::Closing(cause),
            (Phase::Open | Phase::Closing(_), Move::Drained) => Phase::Drained,
            _ => return false,
        };
        self.phase = next;
        true
    }
}
