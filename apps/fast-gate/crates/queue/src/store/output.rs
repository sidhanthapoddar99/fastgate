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
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

mod backing;
mod debit;
mod drain;
mod fingerprint;
pub(crate) use debit::DiskReserves;
pub(crate) use drain::OutputDebit;
mod measure;
mod provider;
mod request;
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
}

impl OutputWriter {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    id: GenerationId,
    boot: String,
    deadline: u64,
    manifest: OutputManifest,
    phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "kebab-case", deny_unknown_fields)]
enum Phase {
    Declared,
    Reserved(Allocation),
    Filling {
        allocation: Allocation,
        root: RootIdentity,
    },
    Measured {
        allocation: Allocation,
        root: RootIdentity,
        peak: u64,
        bytes: u64,
        seal: [u8; 32],
    },
    Protecting {
        allocation: Allocation,
        root: RootIdentity,
        peak: u64,
        bytes: u64,
        seal: [u8; 32],
        control: RootIdentity,
    },
    Published {
        allocation: Allocation,
        root: RootIdentity,
        view: PublishedView,
        control: RootIdentity,
        bytes: u64,
    },
    Removing {
        allocation: Allocation,
        backing: Removal,
    },
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "root",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
enum Removal {
    Unbound,
    Bound(RootIdentity),
    Clearing(RootIdentity),
    Protected {
        root: RootIdentity,
        control: RootIdentity,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Allocation {
    producer: Registration,
    project: String,
    checkout: PathBuf,
    parent: PathBuf,
    nonce: RunId,
    parent_id: RootIdentity,
    filesystem: Filesystem,
}

impl Allocation {
    fn path(&self) -> PathBuf {
        self.parent.join(format!("generation-{}", self.nonce))
    }

    fn clearing(&self) -> PathBuf {
        self.parent.join(format!(".retiring-{}", self.nonce))
    }
}

enum Move {
    Reserve(Allocation),
    Bind(Registration, RootIdentity),
    Collision(Registration),
    Measure(Registration, u64, u64, [u8; 32]),
    Protect(Registration, RootIdentity),
    Publish(OutputCommit),
    BeginRemove(Removal),
    ProviderRemoved(RootIdentity),
    BeginClear(RootIdentity),
    Removed,
}

impl Generation {
    fn expired(&self, boot: &str, now: u64) -> bool {
        self.boot != boot || now >= self.deadline
    }

    fn advance(&mut self, event: Move) -> bool {
        let phase = match (&self.phase, event) {
            (Phase::Declared, Move::Reserve(allocation))
                if id_matches(&allocation.producer, &self.id) =>
            {
                Phase::Reserved(allocation)
            }
            (Phase::Reserved(allocation), Move::Collision(producer))
                if producer == allocation.producer =>
            {
                Phase::Released
            }
            (Phase::Reserved(allocation), Move::Bind(producer, root))
                if producer == allocation.producer =>
            {
                Phase::Filling {
                    allocation: allocation.clone(),
                    root,
                }
            }
            (Phase::Filling { allocation, root }, Move::Measure(producer, peak, bytes, seal))
                if producer == allocation.producer
                    && bytes <= peak
                    && peak <= self.manifest.cap.bytes() =>
            {
                Phase::Measured {
                    allocation: allocation.clone(),
                    root: *root,
                    peak,
                    bytes,
                    seal,
                }
            }
            (
                Phase::Measured {
                    allocation,
                    root,
                    peak,
                    bytes,
                    seal,
                },
                Move::Protect(producer, control),
            ) if producer == allocation.producer => Phase::Protecting {
                allocation: allocation.clone(),
                root: *root,
                peak: *peak,
                bytes: *bytes,
                seal: *seal,
                control,
            },
            (
                Phase::Protecting {
                    allocation,
                    root,
                    bytes,
                    control,
                    seal,
                    ..
                },
                Move::Publish(commit),
            ) if commit.producer == allocation.producer
                && commit.id == self.id
                && commit.view.content == *seal =>
            {
                Phase::Published {
                    allocation: allocation.clone(),
                    root: *root,
                    bytes: *bytes,
                    control: *control,
                    view: commit.view,
                }
            }
            (Phase::Declared, Move::Removed) | (Phase::Removing { .. }, Move::Removed) => {
                Phase::Released
            }
            (Phase::Reserved(allocation), Move::BeginRemove(Removal::Unbound)) => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Unbound,
            },
            (
                Phase::Filling { allocation, root }
                | Phase::Measured {
                    allocation, root, ..
                },
                Move::BeginRemove(Removal::Bound(found)),
            ) if *root == found => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Bound(found),
            },
            (
                Phase::Protecting {
                    allocation,
                    root,
                    control,
                    ..
                }
                | Phase::Published {
                    allocation,
                    root,
                    control,
                    ..
                },
                Move::BeginRemove(Removal::Protected {
                    root: found,
                    control: journal,
                }),
            ) if *root == found && *control == journal => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Protected {
                    root: found,
                    control: journal,
                },
            },
            (
                Phase::Removing {
                    allocation,
                    backing: Removal::Protected { root, control },
                },
                Move::ProviderRemoved(retired),
            ) if *control == retired => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Bound(*root),
            },
            (
                Phase::Removing {
                    allocation,
                    backing: Removal::Bound(root),
                },
                Move::BeginClear(found),
            ) if *root == found => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Clearing(found),
            },
            _ => return false,
        };
        self.phase = phase;
        true
    }
}

fn id_matches(registration: &Registration, id: &GenerationId) -> bool {
    registration.seq != 0 && &registration.run == id.producer()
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
        let allocation = backing::prepare(&claim.manifest.cap, registration, &lease.ticket.who)?;
        let disk = self.output_disk_space(registration, &allocation, &claim.manifest.cap)?;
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
            let created = backing::create(&allocation)?;
            let backing::Created::Bound(path, root) = created else {
                self.change_output(id, Move::Collision(registration.clone()))?;
                return Err(refused(
                    run,
                    "its output generation name already belongs to another directory",
                ));
            };
            self.change_output(id, Move::Bind(registration.clone(), root))?;
            Ok(OutputWriter {
                id: id.clone(),
                path,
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
        let space = crate::disk::Space::read(&allocation.parent, floor)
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
                    root,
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
