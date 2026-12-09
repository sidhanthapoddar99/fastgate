//! Read older job records and recover them under the queue's admission lock.

use super::{Admission, Liveness, Store};
use super::{boot_id, io, read_small, staged};
use crate::jobs::lifecycle::{Job, Move, Phase, Recovery};
use crate::records::{durable, encode, read};
use fastgate_base::RunId;
use fastgate_base::fs::atomic;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{self, Registration};
use std::path::{Path, PathBuf};

impl Store {
    pub(super) fn move_record(&self, _: &Admission, mut job: Job, event: Move<'_>) -> Result<Job> {
        let id = job.id().clone();
        if !job.advance(event) {
            return Err(refused(
                &id,
                "the phase, registration or deadline refused the transition",
            ));
        }
        let path = self.job_path(&id);
        let bytes = encode(&path, &job, "encoded")?;
        durable(&path, atomic::write(&path, &bytes)?)?;
        Ok(job)
    }

    pub(super) fn move_staged_job(
        &self,
        previous: Job,
        event: Move<'_>,
        verify: impl FnOnce(&Admission) -> Result<()>,
    ) -> Result<()> {
        let end = staged::deadline();
        let mut next = previous.clone();
        if !next.advance(event) {
            return Err(refused(
                previous.id(),
                "its exact job refused the staged transition",
            ));
        }
        let path = self.job_path(previous.id());
        let bytes = encode(&path, &next, "encoded")?;
        let staged = staged::Prepared::new(path, bytes, end)?;
        crate::bounded_io::within(Some(end), || {
            let a = self.admission_until(end)?;
            verify(&a)?;
            if self.stored_job(previous.id())?.as_ref() != Some(&previous) {
                return Err(refused(previous.id(), "its job changed during staging"));
            }
            staged.check_parent(Some(super::identity(self.root())?))?;
            let installed = staged.install()?;
            a.release()
                .map_err(|error| io(self.root(), "unlocked after job commit", &error))?;
            installed.sync()
        })
    }

    pub(super) fn read_job_record(&self, id: &RunId) -> Result<Option<Job>> {
        let job = self.stored_job(id)?;
        let boot = boot_id()?;
        if job.as_ref().is_some_and(|job| !job.on_boot(boot)) {
            return Err(refused(id, "its job record belongs to a previous boot"));
        }
        Ok(job)
    }

    pub(super) fn stored_job(&self, id: &RunId) -> Result<Option<Job>> {
        let path = self.job_path(id);
        let Some(job) = read::<Job>(&path)? else {
            return Ok(None);
        };
        if job.id() != id {
            return Err(refused(id, "its job ID changed"));
        }
        Ok(Some(job))
    }

    pub(super) fn job_path(&self, id: &RunId) -> PathBuf {
        self.root().join(format!("job-{id}.json"))
    }
}

impl Store {
    /// Older invocation jobs keep their reserved IDs in their own ledger.
    pub(crate) fn require_run_id(&self, id: &RunId) -> Result<()> {
        if read_small(&self.job_path(id))?.is_some() {
            return Err(refused(id, "this ID is reserved for an invocation job"));
        }
        Ok(())
    }

    /// A closed waiter cannot reserve room even if it still owns the ticket's descriptor.
    pub(super) fn open_job_ticket(&self, ticket: &model::Ticket) -> bool {
        let Some(deadline) = ticket.deadline_tick else {
            return true;
        };
        self.read_job_record(&ticket.run)
            .ok()
            .flatten()
            .is_some_and(|job| {
                job.deadline_tick() == deadline
                    && job.phase() == &Phase::Waiting
                    && self
                        .invocation_open_for_ticket(job.invocation())
                        .unwrap_or(false)
            })
    }

    pub(super) fn job_cancelled(&self, registration: &Registration) -> Result<bool> {
        let Some(job) = self.read_job_record(&registration.run)? else {
            return Ok(false);
        };
        let Some(lease) = job.publishing_or_granted() else {
            return Err(refused(&registration.run, "its queue grant is missing"));
        };
        if lease.registration != *registration {
            return Err(refused(&registration.run, "its queue grant changed"));
        }
        self.stops_job(job.invocation(), registration)
    }

    /// Settle the exact lost job before removing any of its physical ownership evidence.
    pub(super) fn recover_dead_job_lease(
        &self,
        a: &Admission,
        path: &Path,
        run: &RunId,
    ) -> Result<()> {
        let Some(job) = self.stored_job(run)? else {
            return Ok(());
        };
        if job.result().is_some() {
            return Ok(());
        }
        let matching = self
            .read_lease(path)?
            .zip(job.publishing_or_granted())
            .filter(|(actual, expected)| {
                actual.ticket.registration() == expected.registration
                    && actual.grant == expected.grant
            });
        let Some((_, grant)) = matching else {
            return Err(refused(
                run,
                "its dead lease does not match the recorded grant",
            ));
        };
        let registration = grant.registration.clone();
        let record = self
            .launch_record(run)?
            .filter(|record| {
                record.registered == Some(registration.seq)
                    && record
                        .boot_id
                        .as_deref()
                        .is_some_and(|boot| job.on_boot(boot))
            })
            .ok_or_else(|| refused(run, "its launch record does not match the recorded grant"))?;
        if !matches!(self.lease_liveness(path), Liveness::Dead) {
            return Err(refused(run, "its tree has no verified retirement"));
        }
        // Reservation can survive a crash before the Launching write. The launcher
        // needs that write and a live starter lease to authorize any project work.
        // Only the exact pristine record and a proved dead lease certify a non-start.
        let proof = if record.pristine_for(&registration) {
            Recovery::UnpublishedLaunch
        } else {
            Recovery::Retired
        };
        self.move_record(a, job, Move::Recover(&registration, proof))?;
        Ok(())
    }
}

pub(super) fn refused(id: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("job {id} cannot run because {why}"),
    ))
}
