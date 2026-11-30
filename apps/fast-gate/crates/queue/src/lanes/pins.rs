use super::{CargoAnchor, LaneId, MountIntent, RetiredCargo, RootIdentity};
use crate::model::{Registration, RunId};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

mod source;
pub use source::SourceIntent;
use source::{Binding, Move};

/// The lane generation for one controller epoch. A prior coordinator's tokens cannot operate
/// on a recovered pool, even if the slot and numeric sequence are the same.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Generation {
    lane: LaneId,
    epoch: RunId,
    sequence: u64,
}

impl Generation {
    pub fn lane(&self) -> &LaneId {
        &self.lane
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        self.lane == previous.lane
            && self.epoch == previous.epoch
            && self.sequence > previous.sequence
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinError {
    Busy,
    Stale,
    DuplicateConsumer,
    Exhausted,
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Busy => "the lane still has a live ownership claim",
            Self::Stale => "the lane, generation or owner registration does not match",
            Self::DuplicateConsumer => "a consumer was registered twice for the same generation",
            Self::Exhausted => "the lane generation sequence is exhausted",
        })
    }
}

impl std::error::Error for PinError {}

enum Reader {
    Waiting,
    Running(Registration),
}

enum State {
    Vacant,
    Writing(Registration),
    Published(BTreeMap<RunId, Reader>),
    Dirty,
    Retiring,
}

/// The coordinator's resident ownership for one slot. Methods apply only already authorized
/// grants, verified terminal events and funded transitions. Ownership has no release on token
/// drop. Recovery, durable fencing and process verification are the coordinator's responsibility.
pub struct LanePins {
    generation: Generation,
    state: State,
    source: Option<Binding>,
    stage: Option<RootIdentity>,
    warm: Option<CargoAnchor>,
    cargo: Option<RetiredCargo>,
}

impl LanePins {
    /// Start a proven empty slot in the current controller epoch.
    pub fn empty(lane: LaneId, epoch: RunId) -> Self {
        Self {
            generation: Generation {
                lane,
                epoch,
                sequence: 0,
            },
            state: State::Vacant,
            source: None,
            stage: None,
            warm: None,
            cargo: None,
        }
    }

    /// Select a generation with fresh outputs under an authorized writer grant. Preserving a
    /// source archive is independent from permission to reuse any existing Cargo outputs.
    pub fn begin_write(&mut self, writer: Registration) -> Result<Generation, PinError> {
        if self.source.as_ref().is_some_and(Binding::outstanding) {
            return Err(PinError::Busy);
        }
        match &self.state {
            State::Vacant => {}
            State::Published(readers) if readers.is_empty() => {}
            _ => return Err(PinError::Busy),
        }
        self.generation.sequence = self
            .generation
            .sequence
            .checked_add(1)
            .ok_or(PinError::Exhausted)?;
        self.state = State::Writing(writer);
        self.source = None;
        self.warm = None;
        self.cargo = None;
        Ok(self.generation.clone())
    }

    /// Select warm output reuse only from an anchor of the exact previous clean generation.
    pub fn begin_warm_write(
        &mut self,
        writer: Registration,
        anchor: CargoAnchor,
    ) -> Result<Generation, PinError> {
        let current = self
            .retired_source_manifest(&anchor.generation)
            .map_err(|_| PinError::Stale)?;
        if current != anchor.manifest {
            return Err(PinError::Stale);
        }
        let next = self.begin_write(writer)?;
        self.warm = Some(anchor);
        Ok(next)
    }

    pub(super) fn retired_source_manifest(
        &self,
        generation: &Generation,
    ) -> rustix::io::Result<[u8; 32]> {
        if self.generation != *generation {
            return Err(Errno::STALE);
        }
        if !matches!(&self.state, State::Published(readers) if readers.is_empty()) {
            return Err(Errno::BUSY);
        }
        self.source
            .as_ref()
            .filter(|binding| binding.was_published())
            .map(|binding| binding.expected.manifest)
            .ok_or(Errno::STALE)
    }

    pub fn cargo_reuse(&self, generation: &Generation) -> Result<Option<&CargoAnchor>, PinError> {
        self.check_generation(generation)?;
        Ok(self.warm.as_ref())
    }

    /// Bind the managed producer's exact outcome before transferring its clean outputs.
    pub fn record_cargo(&mut self, receipt: RetiredCargo) -> Result<(), PinError> {
        self.check_writer(receipt.generation(), receipt.owner())?;
        if self.cargo.is_some() {
            return Err(PinError::Busy);
        }
        self.cargo = Some(receipt);
        Ok(())
    }

    pub(super) fn retired_cargo(
        &self,
        generation: &Generation,
    ) -> rustix::io::Result<&RetiredCargo> {
        self.cargo
            .as_ref()
            .filter(|cargo| cargo.generation() == generation)
            .ok_or(Errno::STALE)
    }

    pub(super) fn available_stage(
        &mut self,
        generation: &Generation,
        owner: &Registration,
    ) -> Result<&mut Option<RootIdentity>, PinError> {
        self.check_writer(generation, owner)?;
        if self.stage.is_some() {
            return Err(PinError::Busy);
        }
        Ok(&mut self.stage)
    }

    pub(super) fn staging_retirement(
        &mut self,
        generation: &Generation,
        owner: RootIdentity,
    ) -> Result<&mut Option<RootIdentity>, PinError> {
        if !self.is_retiring(generation) || self.stage != Some(owner) {
            return Err(PinError::Stale);
        }
        if self.source.as_ref().is_some_and(Binding::outstanding) {
            return Err(PinError::Busy);
        }
        Ok(&mut self.stage)
    }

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
        self.source = Some(Binding::new(expected));
        Ok(())
    }

    pub(super) fn expects_publication(
        &self,
        generation: &Generation,
        writer: &Registration,
        manifest: [u8; 32],
        policy: [u8; 32],
        logical_root: &Path,
    ) -> bool {
        self.can_publish_source(generation, writer)
            && self.source.as_ref().is_some_and(|binding| {
                binding.expected.manifest == manifest
                    && binding.expected.policy == policy
                    && binding.expected.logical_root == logical_root
            })
    }

    pub(super) fn bind_publication(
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

    pub(super) fn start_publication(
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

    pub(super) fn abort_publication(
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

    pub(super) fn owns_startup(&self, generation: &Generation, mount: &MountIntent) -> bool {
        self.generation == *generation
            && self
                .source
                .as_ref()
                .is_some_and(|binding| binding.starting(mount))
    }

    pub(super) fn retire_publication(
        &mut self,
        generation: &Generation,
        intent: &SourceIntent,
        provider: RootIdentity,
    ) -> Result<(), PinError> {
        self.check_generation(generation)?;
        match &self.state {
            State::Dirty | State::Retiring => {}
            State::Published(readers) if readers.is_empty() => {}
            _ => return Err(PinError::Busy),
        }
        self.publication(generation, intent)?
            .apply(Move::Retire(provider))
    }

    pub(super) fn finish_publication(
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

    pub(super) fn matches_publication(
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

    /// Replace the verified retired writer with every declared consumer in one transition.
    /// The coordinator verifies the write receipt and commits retained funding before using it.
    pub fn publish(
        &mut self,
        generation: &Generation,
        retired: &Registration,
        consumers: impl IntoIterator<Item = RunId>,
    ) -> Result<(), PinError> {
        self.check_writer(generation, retired)?;
        let mut readers = BTreeMap::new();
        if self
            .source
            .as_ref()
            .is_some_and(|binding| binding.ready().is_none())
        {
            return Err(PinError::Stale);
        }
        for job in consumers {
            if readers.insert(job, Reader::Waiting).is_some() {
                return Err(PinError::DuplicateConsumer);
            }
        }
        self.state = State::Published(readers);
        Ok(())
    }

    /// A failed writer with verified retirement leaves its generation eligible only for cleanup.
    pub fn discard_writer(
        &mut self,
        generation: &Generation,
        retired: &Registration,
    ) -> Result<(), PinError> {
        self.check_writer(generation, retired)?;
        self.state = State::Dirty;
        Ok(())
    }

    fn check_writer(
        &self,
        generation: &Generation,
        registration: &Registration,
    ) -> Result<(), PinError> {
        self.check_generation(generation)?;
        match &self.state {
            State::Writing(writer) if writer == registration => Ok(()),
            _ => Err(PinError::Stale),
        }
    }

    /// Bind an already registered reader job to the exact launch grant.
    pub fn start_reader(
        &mut self,
        generation: &Generation,
        registration: Registration,
    ) -> Result<(), PinError> {
        let readers = self.readers(generation)?;
        let reader = readers.get_mut(&registration.run).ok_or(PinError::Stale)?;
        match reader {
            Reader::Waiting => {
                *reader = Reader::Running(registration);
                Ok(())
            }
            Reader::Running(_) => Err(PinError::Busy),
        }
    }

    /// Release only the verified terminal non-start of an exact waiting consumer.
    pub fn reader_did_not_start(
        &mut self,
        generation: &Generation,
        job: &RunId,
    ) -> Result<(), PinError> {
        let readers = self.readers(generation)?;
        if !matches!(readers.get(job), Some(Reader::Waiting)) {
            return Err(PinError::Stale);
        }
        readers.remove(job);
        Ok(())
    }

    /// Release only the verified retirement of the exact registered process tree.
    pub fn reader_retired(
        &mut self,
        generation: &Generation,
        retired: &Registration,
    ) -> Result<(), PinError> {
        let readers = self.readers(generation)?;
        if !matches!(readers.get(&retired.run), Some(Reader::Running(active)) if active == retired)
        {
            return Err(PinError::Stale);
        }
        readers.remove(&retired.run);
        Ok(())
    }

    fn readers(
        &mut self,
        generation: &Generation,
    ) -> Result<&mut BTreeMap<RunId, Reader>, PinError> {
        self.check_generation(generation)?;
        match &mut self.state {
            State::Published(readers) => Ok(readers),
            _ => Err(PinError::Stale),
        }
    }

    pub fn begin_retirement(&mut self, generation: &Generation) -> Result<(), PinError> {
        self.check_generation(generation)?;
        match &self.state {
            State::Dirty => {}
            State::Published(readers) if readers.is_empty() => {}
            _ => return Err(PinError::Busy),
        }
        self.state = State::Retiring;
        Ok(())
    }

    /// Clear the slot only after verified removal and release of outstanding references.
    pub fn finish_retirement(&mut self, generation: &Generation) -> Result<(), PinError> {
        self.check_generation(generation)?;
        if !matches!(self.state, State::Retiring) {
            return Err(PinError::Stale);
        }
        if self.stage.is_some() || self.source.as_ref().is_some_and(Binding::outstanding) {
            return Err(PinError::Busy);
        }
        self.state = State::Vacant;
        self.source = None;
        self.warm = None;
        self.cargo = None;
        Ok(())
    }

    pub(super) fn is_retiring(&self, generation: &Generation) -> bool {
        self.generation == *generation && matches!(self.state, State::Retiring)
    }

    pub(super) fn can_publish_source(&self, generation: &Generation, owner: &Registration) -> bool {
        self.check_writer(generation, owner).is_ok()
    }

    pub(super) fn holds_source(&self, generation: &Generation, owner: &Registration) -> bool {
        self.generation == *generation
            && match &self.state {
                State::Writing(writer) => writer == owner,
                State::Published(readers) => {
                    matches!(readers.get(&owner.run), Some(Reader::Running(reader)) if reader == owner)
                }
                _ => false,
            }
    }

    fn check_generation(&self, generation: &Generation) -> Result<(), PinError> {
        if self.generation == *generation {
            Ok(())
        } else {
            Err(PinError::Stale)
        }
    }
}

#[cfg(test)]
mod tests;
