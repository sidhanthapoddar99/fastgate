//! The durable close fence shared by every job in one invocation.

use crate::model::Registration;
use serde::{Deserialize, Serialize};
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "detail", rename_all = "kebab-case")]
pub(crate) enum Phase {
    Open,
    Closing(Close),
}

/// The first failure may finish its neighbourhood inside its already authorized grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", content = "detail", rename_all = "kebab-case")]
pub enum Close {
    FailFast(Registration),
    Stop(String),
    CoordinatorLost,
}

impl Close {
    pub(crate) fn stops(&self, registration: &Registration) -> bool {
        !matches!(self, Self::FailFast(trigger) if trigger == registration)
    }
}

impl Invocation {
    pub fn open(
        registration: Registration,
        boot: String,
        coordinator: (u32, u64),
        checkout: PathBuf,
        checkout_identity: (u64, u64),
    ) -> Self {
        Self {
            registration,
            boot,
            coordinator,
            checkout,
            checkout_identity,
            phase: Phase::Open,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Returns whether the move changed the fence. A stop supersedes fail-fast.
    pub fn close(&mut self, cause: Close) -> bool {
        match (&self.phase, &cause) {
            (Phase::Open, _)
            | (Phase::Closing(Close::FailFast(_)), Close::Stop(_) | Close::CoordinatorLost) => {
                self.phase = Phase::Closing(cause);
                true
            }
            _ => false,
        }
    }
}
