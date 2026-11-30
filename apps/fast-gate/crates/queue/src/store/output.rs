//! The durable output claim belongs to the same ledger as its job and invocation.

use super::activation::{encode, identity::Filesystem};
use super::job_record::refused;
use super::{Admission, JobLedger, Store, boot_id, io, read_small, staged};
use crate::jobs::lifecycle::Phase as JobPhase;
use crate::jobs::output::{
    GenerationId, OutputCap, OutputCommit, OutputManifest, SealedOutput as PublishedView,
};
use crate::lanes::RootIdentity;
use crate::model::{Registration, RunId};
use fast_gate_diag::Result;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

mod backing;
pub(crate) use backing::disk_parent;
mod debit;
mod drain;
mod fingerprint;
pub(crate) use debit::DiskReserves;
pub(crate) use drain::OutputDebit;
mod measure;
mod provider;
mod request;
mod state;
use state::{Allocation, Generation, Move, Phase, Removal, id_matches};
mod retire;
mod view;
mod watch;
pub(crate) use view::{InputCheck, OutputRead};
pub(crate) use watch::OutputWatch;

/// The directory reserved for this generation's single producer.
#[derive(Debug)]
pub struct OutputWriter {
    id: GenerationId,
    path: PathBuf,
    fd: Arc<OwnedFd>,
}

impl OutputWriter {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AsFd for OutputWriter {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl JobLedger {
    /// Freeze a producer and all its readers before any of them becomes runnable.
    pub fn declare_output(
        &self,
        invocation: &Registration,
        manifest: OutputManifest,
    ) -> Result<GenerationId> {
        let a = self.admission()?;
        let id = GenerationId::planned(invocation.clone(), manifest.producer.clone());
        let deadline = self.output_deadline(&a, &id, &manifest)?;
        let claim = Generation {
            id: id.clone(),
            boot: boot_id()?.into(),
            deadline,
            manifest,
            phase: Phase::Declared,
        };
        a.release()
            .map_err(|e| io(self.root(), "unlocked to stage", &e))?;
        self.commit_output(None, &claim, |a| {
            if self.output_deadline(a, &id, &claim.manifest)? != deadline {
                return Err(refused(id.producer(), "the frozen output deadline changed"));
            }
            Ok(())
        })?;
        Ok(id)
    }

    fn output_deadline(
        &self,
        a: &Admission,
        id: &GenerationId,
        manifest: &OutputManifest,
    ) -> Result<u64> {
        let owner = self.require_open(a, id.invocation())?;
        self.require_outputs(id.producer())?;
        valid_manifest(id, manifest)?;
        if let OutputCap::Disk { backing, .. } = &manifest.cap
            && backing.starts_with(&owner.checkout)
        {
            return Err(refused(
                id.producer(),
                "shared output backing must be outside the checkout",
            ));
        }
        let participants = std::iter::once(&manifest.producer).chain(&manifest.consumers);
        let mut deadline = 0;
        // The invocation reserves membership before the job is written. Require each complete
        // job record as well, so a partly published graph cannot authorize storage.
        for node in participants {
            if !owner.jobs().contains(node) {
                return Err(refused(
                    node,
                    "it is not a member of the output's invocation",
                ));
            }
            let job = self.read_job(a, node, id.invocation())?;
            if job.phase() != &JobPhase::Blocked || !job.live() {
                return Err(refused(
                    node,
                    "its output must be declared before it becomes ready",
                ));
            }
            deadline = deadline.max(job.deadline_tick());
        }
        self.check_reader_lock_overlap(id, manifest)?;
        Ok(deadline)
    }

    fn check_reader_lock_overlap(
        &self,
        id: &GenerationId,
        manifest: &OutputManifest,
    ) -> Result<()> {
        use crate::model::LockMode::Exclusive;
        for other in self.output_records()? {
            if other.id.invocation() == id.invocation()
                && manifest.reader.locks.iter().any(|(name, mode)| {
                    other
                        .manifest
                        .reader
                        .locks
                        .get(name)
                        .is_some_and(|held| *held == Exclusive || *mode == Exclusive)
                })
            {
                return Err(refused(
                    id.producer(),
                    "shared outputs of one graph cannot reserve conflicting locks",
                ));
            }
        }
        Ok(())
    }

    fn output_path(&self, id: &GenerationId) -> PathBuf {
        self.root().join(format!("output-{}.json", id.producer()))
    }

    fn read_output(&self, run: &RunId) -> Result<Option<Generation>> {
        let path = self.root().join(format!("output-{run}.json"));
        let Some(bytes) = read_small(&path)? else {
            return Ok(None);
        };
        let mut record: Generation =
            serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if record.id.producer() != run || &record.manifest.producer != run {
            return Err(refused(run, "the output record changed identity"));
        }
        if matches!(record.phase, Phase::Published { .. }) {
            return Err(refused(
                run,
                "its output has no matching atomic producer commit",
            ));
        }
        if matches!(record.phase, Phase::Protecting { .. })
            && let Some(job) = self.stored_job(run)?
            && let JobPhase::Published(commit) = job.phase()
            && !record.advance(Move::Publish((**commit).clone()))
        {
            return Err(refused(
                run,
                "its producer outcome disagrees with the measured generation",
            ));
        }
        Ok(Some(record))
    }

    fn move_output(&self, claim: Generation, event: Move) -> Result<()> {
        self.move_output_checked(claim, event, |_| Ok(()))
    }

    fn move_output_checked(
        &self,
        current: Generation,
        event: Move,
        verify: impl FnOnce(&Admission) -> Result<()>,
    ) -> Result<()> {
        let mut next = current.clone();
        if !next.advance(event) {
            return Err(refused(
                current.id.producer(),
                "its output phase refused the transition",
            ));
        }
        self.commit_output(Some(&current), &next, verify)
    }

    fn commit_output(
        &self,
        before: Option<&Generation>,
        after: &Generation,
        verify: impl FnOnce(&Admission) -> Result<()>,
    ) -> Result<()> {
        let end = staged::deadline();
        let path = self.output_path(&after.id);
        let bytes = encode(&path, after)?;
        let prepared = staged::Prepared::new(path, bytes, end, false)?;
        crate::bounded_io::within(Some(end), || {
            let a = self.admission_until(end)?;
            if self.read_output(after.id.producer())?.as_ref() != before {
                return Err(refused(
                    after.id.producer(),
                    "its output changed while staging a transition",
                ));
            }
            verify(&a)?;
            prepared.check_parent(Some(super::identity(self.root())?))?;
            let installed = prepared.install(before.is_some())?;
            a.release()
                .map_err(|error| io(self.root(), "unlocked after output commit", &error))?;
            installed.sync()
        })
    }
}

impl Store {
    /// Commit the name before creating it. A launcher requires the completed identity binding.
    pub(crate) fn fund_output(
        &self,
        id: &GenerationId,
        registration: &Registration,
    ) -> Result<OutputWriter> {
        let run = id.producer();
        let claim = self
            .output_claim(run)?
            .filter(|claim| &claim.id == id)
            .ok_or_else(|| refused(run, "its output declaration is missing"))?;
        let lease = self
            .read_lease(&self.lease_path(run))?
            .filter(|lease| lease.ticket.registration() == *registration)
            .ok_or_else(|| refused(run, "the producer's output grant is missing"))?;
        let (mut allocation, parent) =
            backing::prepare(&claim.manifest.cap, registration, &lease.ticket.who)?;
        allocation.grant_parent = lease.ticket.allocation_parent().cloned();
        let disk =
            self.output_disk_space(registration, &allocation, &parent, &claim.manifest.cap)?;
        let (ledger, job) = self
            .granted_job(registration)?
            .filter(|(_, job)| job.invocation() == id.invocation())
            .ok_or_else(|| refused(run, "no live exact grant can fund its output"))?;
        let end = job
            .deadline()
            .ok_or_else(|| refused(run, "its output deadline expired"))?;
        crate::bounded_io::within(Some(end), || {
            ledger.move_output_checked(claim.clone(), Move::Reserve(allocation.clone()), |a| {
                self.check_funding(a, &claim, registration)?;
                if let Some(space) = &disk {
                    debit::check_room(self, run, space, claim.manifest.cap.bytes())?;
                }
                Ok(())
            })?;
            let created = backing::create(&allocation, &parent)?;
            let backing::Created::Bound(fd, root) = created else {
                self.change_output(id, Move::Collision(registration.clone()))?;
                return Err(refused(
                    run,
                    "its output generation name already belongs to another directory",
                ));
            };
            self.change_output(id, Move::Bind(registration.clone(), root))?;
            Ok(OutputWriter {
                id: id.clone(),
                path: allocation.path(),
                fd: Arc::new(fd),
            })
        })
    }

    fn check_funding(
        &self,
        a: &Admission,
        claim: &Generation,
        registration: &Registration,
    ) -> Result<()> {
        let run = &registration.run;
        let (ledger, job) = self
            .granted_job(registration)?
            .filter(|(_, job)| job.invocation() == claim.id.invocation() && job.live())
            .ok_or_else(|| refused(run, "no live exact grant can fund its output"))?;
        ledger.require_open(a, claim.id.invocation())?;
        if !matches!(
            job.phase(),
            JobPhase::Admitted {
                handoff: crate::jobs::lifecycle::Handoff::Pending,
                ..
            }
        ) {
            return Err(refused(run, "its output must be funded before launch"));
        }
        self.check_output_allowance(claim, a, registration)
    }

    fn output_disk_space(
        &self,
        registration: &Registration,
        allocation: &Allocation,
        parent: &OwnedFd,
        cap: &OutputCap,
    ) -> Result<Option<crate::disk::Space>> {
        if !matches!(cap, OutputCap::Disk { .. }) {
            return Ok(None);
        }
        let run = &registration.run;
        let lease = self
            .read_lease(&self.lease_path(run))?
            .filter(|lease| lease.ticket.registration() == *registration)
            .ok_or_else(|| refused(run, "the producer's output grant is missing"))?;
        let floor = lease
            .ticket
            .disk
            .as_ref()
            .map_or(crate::model::Amount::Count(0), crate::disk::Policy::floor);
        let fd = rustix::io::dup(parent).map_err(|error| {
            io(
                &allocation.parent,
                "pinned for disk measurement",
                &error.into(),
            )
        })?;
        let space = crate::disk::Space::read_pinned(Arc::new(fd), allocation.parent.clone(), floor)
            .map_err(|error| io(&allocation.parent, "measured for output charge", &error))?
            .filter(|space| space.filesystem_device == allocation.parent_id.device)
            .ok_or_else(|| refused(run, "its output disk did not match the planned backing"))?;
        Ok(Some(space))
    }

    fn check_output_allowance(
        &self,
        claim: &Generation,
        _: &Admission,
        registration: &Registration,
    ) -> Result<()> {
        let run = id_matches(registration, &claim.id)
            .then_some(&registration.run)
            .ok_or_else(|| {
                refused(
                    claim.id.producer(),
                    "another producer cannot fund this output",
                )
            })?;
        let grant = self
            .read_lease(&self.lease_path(run))?
            .filter(|lease| lease.ticket.registration() == *registration)
            .map(|lease| lease.grant)
            .ok_or_else(|| refused(run, "the producer's output grant is missing"))?;
        let ram = match claim.manifest.cap {
            OutputCap::Ram { bytes } => bytes.get(),
            OutputCap::Disk { .. } => 0,
        };
        let reader = &claim.manifest.reader;
        if grant.memory
            < ram
                .saturating_add(reader.memory.get())
                .saturating_add(claim.manifest.provider_ram)
            || grant.threads < reader.threads.get()
        {
            return Err(refused(
                run,
                "its grant does not cover the output and reader room",
            ));
        }
        Ok(())
    }

    pub(crate) fn watch_output(&self, registration: &Registration) -> Result<Option<OutputWatch>> {
        let run = &registration.run;
        let Some(claim) = self.output_claim(run)? else {
            return Ok(None);
        };
        let lease = self
            .read_lease(&self.lease_path(run))?
            .filter(|lease| lease.ticket.registration() == *registration)
            .ok_or_else(|| refused(run, "the producer's output grant is missing"))?;
        let floor = lease.ticket.disk.as_ref().map(crate::disk::Policy::floor);
        match claim.phase {
            Phase::Filling { allocation, root }
                if allocation.producer == *registration && claim.boot == boot_id()? =>
            {
                Ok(Some(OutputWatch {
                    id: claim.id,
                    path: allocation.path(),
                    fd: Arc::new(backing::open_bound(run, &claim.boot, &allocation, root)?),
                    logical: claim.manifest.logical_root,
                    cap: claim.manifest.cap.bytes(),
                    floor: match claim.manifest.cap {
                        OutputCap::Ram { .. } => None,
                        OutputCap::Disk { .. } => {
                            Some(floor.unwrap_or(crate::model::Amount::Count(0)))
                        }
                    },
                    peak: 0,
                    next_sample: std::time::Instant::now(),
                }))
            }
            _ => Err(refused(
                run,
                "the output backing has no matching funded identity",
            )),
        }
    }

    fn record_output_measure(
        &self,
        id: &GenerationId,
        registration: &Registration,
        peak: u64,
        bytes: u64,
        seal: [u8; 32],
    ) -> Result<()> {
        self.change_output(id, Move::Measure(registration.clone(), peak, bytes, seal))
    }

    pub(super) fn verify_output_commit(&self, commit: &OutputCommit) -> Result<()> {
        let run = commit.id.producer();
        let mut generation = self
            .output_claim(run)?
            .ok_or_else(|| refused(run, "its output claim disappeared before publication"))?;
        if !generation.advance(Move::Publish(commit.clone())) {
            return Err(refused(
                run,
                "its producer commit no longer matches the sealed output",
            ));
        }
        Ok(())
    }

    fn output_claim(&self, run: &RunId) -> Result<Option<Generation>> {
        match self.jobs() {
            Some(ledger) => ledger.read_output(run),
            None => Ok(None),
        }
    }

    fn change_output(&self, id: &GenerationId, event: Move) -> Result<()> {
        let run = id.producer();
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the output ledger is not active"))?;
        let record = ledger
            .read_output(run)?
            .filter(|record| &record.id == id)
            .ok_or_else(|| refused(run, "its output claim is missing"))?;
        ledger.move_output(record, event)
    }
}

fn valid_manifest(id: &GenerationId, manifest: &OutputManifest) -> Result<()> {
    let paths = &manifest.logical_root;
    let relative = paths
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    let disk = match &manifest.cap {
        OutputCap::Disk { backing, .. } => {
            backing.is_absolute()
                && backing
                    .components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        }
        OutputCap::Ram { .. } => true,
    };
    if !relative
        || paths.as_os_str().is_empty()
        || !disk
        || manifest.consumers.is_empty()
        || manifest.consumers.contains(id.producer())
    {
        return Err(refused(
            id.producer(),
            "its output manifest has an invalid root, backing or reader",
        ));
    }
    Ok(())
}
