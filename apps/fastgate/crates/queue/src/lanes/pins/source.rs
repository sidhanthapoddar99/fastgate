use super::{Generation, LanePins, PinError, State};
use crate::lanes::{MountIntent, RootIdentity};
use crate::model::Registration;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The logical source committed by the coordinator's write intent before publication.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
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

    pub fn expects_mount(&self) -> bool {
        matches!(self.phase, Provider::Expected)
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

impl LanePins {
    /// Install the source identity from the exact authorized mutation intent once.
    pub fn expect_source(
        &mut self,
        generation: &Generation,
        writer: &Registration,
        expected: SourceIntent,
    ) -> Result<(), PinError> {
        self.check_writer(generation, writer)?;
        if self.source.is_some() {
            return Err(PinError::Busy);
        }
        if self
            .warm
            .as_ref()
            .is_some_and(|anchor| anchor.manifest != expected.manifest)
        {
            return Err(PinError::Stale);
        }
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.expect_source(&owner, expected.clone())
        })
        .map_err(|_| PinError::Journal)?;
        self.source = Some(Binding::new(expected));
        Ok(())
    }

    pub(in crate::lanes) fn expects_publication(
        &self,
        generation: &Generation,
        writer: &Registration,
        manifest: [u8; 32],
        policy: [u8; 32],
        logical_root: &Path,
    ) -> bool {
        self.can_publish_source(generation, writer)
            && self.source.as_ref().is_some_and(|binding| {
                binding.expects_mount()
                    && binding.expected.manifest == manifest
                    && binding.expected.policy == policy
                    && binding.expected.logical_root == logical_root
            })
    }

    pub(in crate::lanes) fn bind_publication(
        &mut self,
        generation: &Generation,
        writer: &Registration,
        intent: &SourceIntent,
        mount: &MountIntent,
        provider: RootIdentity,
    ) -> Result<(), PinError> {
        self.check_writer(generation, writer)?;
        let binding = self.source.as_mut().ok_or(PinError::Stale)?;
        if binding.expected != *intent {
            return Err(PinError::Stale);
        }
        binding.apply(Move::Bind(mount, provider))
    }

    pub(in crate::lanes) fn start_publication(
        &mut self,
        generation: &Generation,
        writer: &Registration,
        mount: &MountIntent,
    ) -> Result<(), PinError> {
        self.check_writer(generation, writer)?;
        self.source
            .as_mut()
            .ok_or(PinError::Stale)?
            .apply(Move::Start(mount))
    }

    pub(in crate::lanes) fn abort_publication(
        &mut self,
        generation: &Generation,
        mount: &MountIntent,
    ) -> Result<(), PinError> {
        self.check_generation(generation)?;
        self.source
            .as_mut()
            .ok_or(PinError::Stale)?
            .apply(Move::AbortStart(mount))
    }

    pub(in crate::lanes) fn owns_startup(
        &self,
        generation: &Generation,
        mount: &MountIntent,
    ) -> bool {
        self.generation == *generation
            && self
                .source
                .as_ref()
                .is_some_and(|binding| binding.starting(mount))
    }

    pub(in crate::lanes) fn retire_publication(
        &mut self,
        generation: &Generation,
        intent: &SourceIntent,
        provider: RootIdentity,
    ) -> Result<(), PinError> {
        self.check_generation(generation)?;
        self.verify_scope_retirement()?;
        match &self.state {
            State::Dirty | State::Retiring => {}
            State::Published(readers) if readers.is_empty() => {}
            _ => return Err(PinError::Busy),
        }
        self.publication(generation, intent)?
            .apply(Move::Retire(provider))
    }

    pub(in crate::lanes) fn finish_publication(
        &mut self,
        generation: &Generation,
        intent: &SourceIntent,
        provider: RootIdentity,
    ) -> Result<(), PinError> {
        self.publication(generation, intent)?
            .apply(Move::Removed(provider))
    }

    fn publication(
        &mut self,
        generation: &Generation,
        intent: &SourceIntent,
    ) -> Result<&mut Binding, PinError> {
        self.check_generation(generation)?;
        self.source
            .as_mut()
            .filter(|binding| binding.expected == *intent)
            .ok_or(PinError::Stale)
    }

    pub(in crate::lanes) fn matches_publication(
        &self,
        generation: &Generation,
        intent: &SourceIntent,
        provider: RootIdentity,
    ) -> bool {
        self.generation == *generation
            && self.source.as_ref().is_some_and(|binding| {
                binding.expected == *intent && binding.ready() == Some(provider)
            })
    }
}
