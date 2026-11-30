use super::PinError;
use crate::lanes::{MountIntent, RootIdentity};
use std::path::PathBuf;

/// The logical source committed by the coordinator's write intent before publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceIntent {
    pub manifest: [u8; 32],
    pub policy: [u8; 32],
    pub logical_root: PathBuf,
}

enum Provider {
    Expected,
    Starting(MountIntent),
    Mounted(RootIdentity),
    Retiring(RootIdentity),
    Retired,
}

pub(super) enum Move<'a> {
    Start(&'a MountIntent),
    Bind(&'a MountIntent, RootIdentity),
    AbortStart(&'a MountIntent),
    Retire(RootIdentity),
    Removed(RootIdentity),
}

pub(super) struct Binding {
    pub expected: SourceIntent,
    phase: Provider,
}

impl Binding {
    pub fn new(expected: SourceIntent) -> Self {
        Self {
            expected,
            phase: Provider::Expected,
        }
    }

    pub fn apply(&mut self, event: Move<'_>) -> Result<(), PinError> {
        self.phase = match (&self.phase, event) {
            (Provider::Expected, Move::Start(plan)) => Provider::Starting(plan.clone()),
            (Provider::Starting(current), Move::Bind(plan, identity)) if current == plan => {
                Provider::Mounted(identity)
            }
            (Provider::Starting(current), Move::AbortStart(plan)) if current == plan => {
                Provider::Expected
            }
            (Provider::Mounted(current) | Provider::Retiring(current), Move::Retire(identity))
                if *current == identity =>
            {
                Provider::Retiring(identity)
            }
            (Provider::Retiring(current), Move::Removed(identity)) if *current == identity => {
                Provider::Retired
            }
            _ => return Err(PinError::Stale),
        };
        Ok(())
    }

    pub fn outstanding(&self) -> bool {
        !matches!(self.phase, Provider::Expected | Provider::Retired)
    }

    pub fn starting(&self, mount: &MountIntent) -> bool {
        matches!(&self.phase, Provider::Starting(active) if active == mount)
    }

    pub fn ready(&self) -> Option<RootIdentity> {
        match self.phase {
            Provider::Mounted(root) => Some(root),
            _ => None,
        }
    }

    pub fn was_published(&self) -> bool {
        matches!(
            self.phase,
            Provider::Mounted(_) | Provider::Retiring(_) | Provider::Retired
        )
    }
}
