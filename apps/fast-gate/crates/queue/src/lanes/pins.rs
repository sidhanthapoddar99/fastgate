use super::journal::{LaneJournal, Object, Owner};
use super::{CargoAnchor, LaneId, RetiredCargo, RootIdentity};
use crate::model::{Registration, RunId};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

mod source;
use source::Binding;
pub use source::SourceIntent;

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

    pub fn epoch(&self) -> &RunId {
        &self.epoch
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        self.lane == previous.lane
            && self.epoch == previous.epoch
            && self.sequence > previous.sequence
    }

    pub(super) fn matches_journal(&self, owner: &Owner) -> bool {
        self.epoch == owner.epoch && self.sequence == owner.generation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinError {
    Busy,
    Stale,
    DuplicateConsumer,
    Exhausted,
    Journal,
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Busy => "the lane still has a live ownership claim",
            Self::Stale => "the lane, generation or owner registration does not match",
            Self::DuplicateConsumer => "a consumer was registered twice for the same generation",
            Self::Exhausted => "the lane generation sequence is exhausted",
            Self::Journal => "the lane ownership journal could not be verified or flushed",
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
    journal: Option<Arc<Mutex<LaneJournal>>>,
}

impl LanePins {
    /// Open a queue-funded control directory. A previous owner's record must be reconciled
    /// before another generation can start.
    pub fn open(
        lane: LaneId,
        epoch: RunId,
        control: &Path,
        identity: RootIdentity,
    ) -> std::io::Result<Self> {
        let journal = LaneJournal::open(control, identity, &lane)?;
        if journal.active().is_some() {
            return Err(Errno::BUSY.into());
        }
        let mut pins = Self::new(lane, epoch);
        pins.journal = Some(Arc::new(Mutex::new(journal)));
        Ok(pins)
    }

    #[cfg(test)]
    pub(super) fn empty(lane: LaneId, epoch: RunId) -> Self {
        Self::new(lane, epoch)
    }

    fn new(lane: LaneId, epoch: RunId) -> Self {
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
            journal: None,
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
        let sequence = self
            .generation
            .sequence
            .checked_add(1)
            .ok_or(PinError::Exhausted)?;
        self.write_ahead(|journal| {
            let previous = journal.active().cloned();
            journal.begin(
                previous.as_ref(),
                Owner {
                    epoch: self.generation.epoch.clone(),
                    generation: sequence,
                    writer: writer.clone(),
                },
            )
        })
        .map_err(|_| PinError::Journal)?;
        self.generation.sequence = sequence;
        self.state = State::Writing(writer);
        self.source = None;
        self.warm = None;
        self.cargo = None;
        Ok(self.generation.clone())
    }

    pub(super) fn write_ahead(
        &self,
        update: impl FnOnce(&mut LaneJournal) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if let Some(journal) = &self.journal {
            let mut locked = super::journal::try_lock(journal)?;
            update(&mut locked)?;
        }
        Ok(())
    }

    pub(super) fn journal(&self) -> Option<Arc<Mutex<LaneJournal>>> {
        self.journal.clone()
    }

    /// Enroll the supervisor's verified cgroup in the lane journal before the payload can exec.
    pub fn launch_pinned(
        &self,
        generation: &Generation,
        lease: &mut crate::Lease,
        argv: &[std::ffi::OsString],
        setup: impl FnOnce(&mut std::process::Command),
    ) -> fast_gate_diag::Result<crate::Launch> {
        self.launch_pinned_with_wait(generation, lease, argv, crate::launch::StartWait::No, setup)
    }

    pub(super) fn launch_pinned_with_wait(
        &self,
        generation: &Generation,
        lease: &mut crate::Lease,
        argv: &[std::ffi::OsString],
        wait: crate::launch::StartWait,
        setup: impl FnOnce(&mut std::process::Command),
    ) -> fast_gate_diag::Result<crate::Launch> {
        let registration = lease.record().ticket.registration();
        if self.journal.is_none()
            || lease.is_inherited()
            || !self.holds_source(generation, &registration)
        {
            return Err(crate::store::io(
                std::path::Path::new("lane"),
                "authorized for launch",
                &Errno::STALE.into(),
            ));
        }
        let journal = self
            .journal
            .clone()
            .expect("a pinned launch requires a journal");
        lease.launch_lane(argv, wait, setup, &mut |slice, owned, cutoff| {
            super::journal::enroll_scope(
                journal.clone(),
                generation.clone(),
                registration.clone(),
                slice,
                owned,
                cutoff,
            )
        })
    }

    pub(super) fn claim_object(&self, key: String, intent: Object) -> std::io::Result<()> {
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.reserve(&owner, [(key, intent)])
        })
    }

    pub(super) fn bind_object(&self, key: &str, identity: RootIdentity) -> std::io::Result<()> {
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.bind(&owner, key, identity)
        })
    }

    pub(super) fn release_object(&self, key: &str) -> std::io::Result<()> {
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.removed(&owner, key)
        })
    }

    /// Select warm output reuse only from an anchor of the exact previous clean generation.
    pub fn begin_warm_write(
        &mut self,
        writer: Registration,
        anchor: CargoAnchor,
        expected_source: [u8; 32],
    ) -> Result<Generation, PinError> {
        let current = self
            .retired_source_manifest(&anchor.generation)
            .map_err(|_| PinError::Stale)?;
        if current != anchor.manifest || expected_source != anchor.manifest {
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
        if !self.source.as_ref().is_some_and(|binding| {
            binding.ready().is_some() && binding.expected.manifest == receipt.source()
        }) {
            return Err(PinError::Stale);
        }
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

    /// Replace the verified retired writer with every declared consumer in one transition.
    /// The coordinator verifies the write receipt and commits retained funding before using it.
    pub fn publish(
        &mut self,
        generation: &Generation,
        retired: &Registration,
        consumers: impl IntoIterator<Item = RunId>,
    ) -> Result<(), PinError> {
        self.check_writer(generation, retired)?;
        self.verify_scope_retirement()?;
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
        self.verify_scope_retirement()?;
        self.state = State::Dirty;
        Ok(())
    }

    fn verify_scope_retirement(&self) -> Result<(), PinError> {
        self.write_ahead(|journal| journal.check_scopes(None))
            .map_err(|error| {
                if error.raw_os_error() == Some(Errno::BUSY.raw_os_error()) {
                    PinError::Busy
                } else {
                    PinError::Journal
                }
            })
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
        match self.readers(generation)?.get(&registration.run) {
            Some(Reader::Waiting) => {}
            Some(Reader::Running(_)) => return Err(PinError::Busy),
            None => return Err(PinError::Stale),
        }
        self.journal_reader(&registration, true)?;
        let run = registration.run.clone();
        self.readers(generation)?
            .insert(run, Reader::Running(registration));
        Ok(())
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
        if !matches!(self.readers(generation)?.get(&retired.run), Some(Reader::Running(active)) if active == retired)
        {
            return Err(PinError::Stale);
        }
        self.journal_reader(retired, false)?;
        self.readers(generation)?.remove(&retired.run);
        Ok(())
    }

    fn journal_reader(&self, registration: &Registration, active: bool) -> Result<(), PinError> {
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.reader(&owner, registration, active)
        })
        .map_err(|_| PinError::Journal)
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
        self.write_ahead(|journal| {
            let owner = journal.active().cloned().ok_or(Errno::STALE)?;
            journal.finish(&owner)
        })
        .map_err(|_| PinError::Journal)?;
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
