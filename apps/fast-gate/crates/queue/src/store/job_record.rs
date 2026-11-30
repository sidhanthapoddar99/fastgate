//! Every job transition reads and writes its record under the verified v2 admission lock.

use super::activation::{durable, encode, publish_new};
use super::{Admission, JobLedger, LaunchRecord, Liveness, Stage, Store, StoreKind};
use super::{boot_id, io, read_small};
use crate::jobs::lifecycle::{Handoff, Job, Move, OwnedGrant, Phase, Recovery, Verdict};
use crate::model::{self, Registration, RunId, boot_ms};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use fast_gate_home::atomic;
use std::path::{Path, PathBuf};
use std::time::Instant;

impl JobLedger {
    pub fn register_job(
        &self,
        id: RunId,
        invocation: Registration,
        input: String,
        deadline: Instant,
    ) -> Result<Job> {
        let first_tick = boot_ms();
        let deadline_ms = first_tick
            .checked_add(
                u64::try_from(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis(),
                )
                .map_err(|_| refused(&id, "its deadline cannot be represented"))?,
            )
            .ok_or_else(|| refused(&id, "its deadline cannot be represented"))?;
        let a = self.admission_until(deadline)?;
        let mut owner = self.require_open(&a, &invocation)?;
        if invocation.seq == 0 || input.is_empty() || deadline_ms <= boot_ms() {
            return Err(refused(
                &id,
                "its invocation, input or deadline could not be verified",
            ));
        }
        if self.store()?.state(&id)?.is_some() {
            return Err(refused(&id, "a queue registration already uses this ID"));
        }
        let path = self.job_path(&id);
        if read_small(&path)?.is_some() {
            return Err(refused(&id, "this job ID is already reserved"));
        }
        self.register_member(&a, &mut owner, &id)?;
        let job = Job::new(id, invocation, input, boot_id()?.into(), deadline_ms);
        let bytes = encode(&path, &job)?;
        publish_new(&path, &bytes)?;
        Ok(job)
    }

    /// Make a job runnable within its frozen invocation.
    pub fn ready_job(&self, id: &RunId, invocation: &Registration) -> Result<Job> {
        let a = self.admission()?;
        self.require_open(&a, invocation)?;
        self.advance_job(&a, id, invocation, Move::Ready)
    }

    pub(crate) fn advance_job(
        &self,
        a: &Admission,
        id: &RunId,
        invocation: &Registration,
        event: Move<'_>,
    ) -> Result<Job> {
        let job = self.read_job(a, id, invocation)?;
        self.move_record(a, job, event)
    }

    pub(super) fn move_record(&self, _: &Admission, mut job: Job, event: Move<'_>) -> Result<Job> {
        let id = job.id().clone();
        if !job.advance(event, boot_ms()) {
            return Err(refused(
                &id,
                "the phase, registration or deadline refused the transition",
            ));
        }
        let path = self.job_path(&id);
        let bytes = encode(&path, &job)?;
        durable(&path, atomic::write(&path, &bytes)?)?;
        Ok(job)
    }

    /// Read the phase under admission to check the caller's exact invocation.
    pub fn job(&self, id: &RunId, invocation: &Registration) -> Result<Job> {
        let a = self.admission()?;
        self.read_job(&a, id, invocation)
    }

    pub(super) fn move_staged_job(
        &self,
        previous: Job,
        event: Move<'_>,
        verify: impl FnOnce(&Admission) -> Result<()>,
    ) -> Result<Job> {
        let end = super::staged::deadline();
        let mut next = previous.clone();
        if !next.advance(event, boot_ms()) {
            return Err(refused(
                previous.id(),
                "its exact job refused the staged transition",
            ));
        }
        let path = self.job_path(previous.id());
        let bytes = encode(&path, &next)?;
        let prepared = super::staged::Prepared::new(path, bytes, end, false)?;
        crate::bounded_io::within(Some(end), || {
            let a = self.admission_until(end)?;
            if self.stored_job(previous.id())?.as_ref() != Some(&previous) {
                return Err(refused(previous.id(), "its job changed during staging"));
            }
            verify(&a)?;
            prepared.check_parent(Some(super::identity(self.root())?))?;
            let installed = prepared.install(true)?;
            a.release()
                .map_err(|error| io(self.root(), "unlocked after job commit", &error))?;
            installed.sync()?;
            Ok(next)
        })
    }

    pub(super) fn read_job(
        &self,
        _: &Admission,
        id: &RunId,
        invocation: &Registration,
    ) -> Result<Job> {
        let job = self
            .read_job_record(id)?
            .ok_or_else(|| refused(id, "its job record is missing"))?;
        if job.invocation() != invocation {
            return Err(refused(id, "its job record belongs to another invocation"));
        }
        Ok(job)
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
        let Some(bytes) = read_small(&path)? else {
            return Ok(None);
        };
        let job: Job = serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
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
    pub(crate) fn jobs(&self) -> Option<&JobLedger> {
        match &self.kind {
            StoreKind::Legacy => None,
            StoreKind::Jobs(ledger) => Some(ledger),
        }
    }

    /// A reserved job ID can only be admitted through its own ready job record.
    pub(crate) fn check_job_wait(
        &self,
        a: &Admission,
        id: &RunId,
        checkout: &Path,
        job: Option<&Job>,
    ) -> Result<()> {
        match (self.jobs(), job) {
            (Some(ledger), Some(expected)) => {
                let current = ledger.read_job(a, id, expected.invocation())?;
                let invocation = ledger.require_open(a, current.invocation())?;
                if invocation.checkout != checkout {
                    return Err(refused(id, "the request uses another checkout"));
                }
                if current != *expected || current.phase() != &Phase::Waiting || !current.live() {
                    return Err(refused(
                        id,
                        "the job is no longer waiting within its deadline",
                    ));
                }
            }
            (Some(ledger), None) if read_small(&ledger.job_path(id))?.is_some() => {
                return Err(refused(id, "this ID is reserved for an invocation job"));
            }
            (None, Some(_)) => return Err(refused(id, "the job ledger is not active")),
            _ => {}
        }
        Ok(())
    }

    /// A closed waiter cannot reserve room even if it still owns the ticket's descriptor.
    pub(super) fn open_job_ticket(&self, ticket: &model::Ticket) -> bool {
        let Some(deadline) = ticket.deadline_tick else {
            return true;
        };
        self.jobs()
            .and_then(|ledger| {
                let job = ledger.read_job_record(&ticket.run).ok().flatten()?;
                Some(
                    job.deadline_tick() == deadline
                        && job.phase() == &Phase::Waiting
                        && ledger.open_job_ticket(job.invocation()).unwrap_or(false),
                )
            })
            .unwrap_or(false)
    }

    pub(super) fn job_cancelled(&self, registration: &Registration) -> Result<bool> {
        let Some(ledger) = self.jobs() else {
            return Ok(false);
        };
        let Some(job) = ledger.read_job_record(&registration.run)? else {
            return Ok(false);
        };
        let Some(lease) = job.owned_grant() else {
            return Err(refused(&registration.run, "its queue grant is missing"));
        };
        if lease.registration != *registration {
            return Err(refused(&registration.run, "its queue grant changed"));
        }
        ledger.stops_job(job.invocation())
    }

    pub(super) fn granted_job(
        &self,
        registration: &Registration,
    ) -> Result<Option<(&JobLedger, Job)>> {
        let Some(ledger) = self.jobs() else {
            return Ok(None);
        };
        let Some(job) = ledger.read_job_record(&registration.run)? else {
            return Ok(None);
        };
        let run = &registration.run;
        let grant = job
            .owned_grant()
            .ok_or_else(|| refused(run, "its job grant is missing"))?;
        let live = self.read_lease(&self.lease_path(run))?;
        if grant.registration != *registration
            || !live.is_some_and(|lease| {
                lease.ticket.registration() == *registration && lease.grant == grant.grant
            })
        {
            return Err(refused(
                run,
                "its physical lease does not match the job's grant",
            ));
        }
        Ok(Some((ledger, job)))
    }

    pub(crate) fn job_deadline(&self, registration: &Registration) -> Result<Instant> {
        self.granted_job(registration)?
            .and_then(|(_, job)| job.deadline())
            .ok_or_else(|| refused(&registration.run, "its job deadline expired or is missing"))
    }

    /// Pair the exact grant and prepared input with a unique, starter-owned launch receipt.
    pub(crate) fn reserve_job_launch(
        &self,
        a: &Admission,
        registration: &Registration,
        input: Option<&str>,
        receipt: &str,
    ) -> Result<()> {
        match (self.granted_job(registration)?, input) {
            (Some((ledger, job)), Some(input)) => {
                ledger.require_open(a, job.invocation())?;
                ledger.advance_job(
                    a,
                    job.id(),
                    job.invocation(),
                    Move::Reserve(registration, input, receipt),
                )?;
                Ok(())
            }
            (None, None) => Ok(()),
            _ => Err(refused(
                &registration.run,
                "the prepared job handoff is missing",
            )),
        }
    }

    /// Arm the private gate once. A new sample can retry the same gate while RAM is short.
    pub(crate) fn arm_job_gate(
        &self,
        a: &Admission,
        registration: &Registration,
        receipt: &str,
    ) -> Result<()> {
        let Some((ledger, job)) = self.granted_job(registration)? else {
            return Ok(());
        };
        ledger.require_open(a, job.invocation())?;
        if !job.live() {
            return Err(refused(job.id(), "its job deadline expired"));
        }
        if !matches!(job.phase(), Phase::Admitted { handoff: Handoff::Consumed(bound), .. } if bound == receipt)
        {
            ledger.advance_job(
                a,
                job.id(),
                job.invocation(),
                Move::Authorize(registration, receipt),
            )?;
        }
        Ok(())
    }

    /// The launcher alone can report the exec receipt for its own exact handoff.
    pub(crate) fn record_job_exec(&self, registration: &Registration, receipt: &str) -> Result<()> {
        let Some(ledger) = self.jobs() else {
            return Ok(());
        };
        if ledger.read_job_record(&registration.run)?.is_none() {
            return Ok(());
        }
        let a = self.admission()?;
        let Some((ledger, job)) = self.granted_job(registration)? else {
            return Err(refused(&registration.run, "its job record disappeared"));
        };
        let record = self.registered_launch(registration)?;
        if record.ack.as_deref() != Some(receipt)
            || record.supervisor != Some(crate::machine::procs::this_process()?)
        {
            return Err(refused(
                job.id(),
                "the exec receipt belongs to another launcher",
            ));
        }
        ledger.advance_job(
            &a,
            job.id(),
            job.invocation(),
            Move::Started(registration, receipt),
        )?;
        Ok(())
    }

    pub(crate) fn verify_job_worker(
        &self,
        registration: &Registration,
        invocation: &Registration,
        input: &str,
    ) -> Result<()> {
        let _a = self.admission()?;
        let Some((_, job)) = self.granted_job(registration)? else {
            return Err(refused(&registration.run, "its job record disappeared"));
        };
        let record = self.registered_launch(registration)?;
        let receipt = record.ack.as_deref();
        let authorized = match job.phase() {
            Phase::Admitted {
                handoff: Handoff::Consumed(name),
                ..
            } => receipt == Some(name.as_str()),
            Phase::Running(_) => receipt.is_some(),
            _ => false,
        };
        if !authorized
            || record.stage != Stage::Running
            || job.input() != input
            || job.invocation() != invocation
        {
            return Err(refused(
                job.id(),
                "its exact payload handoff or selection could not be verified",
            ));
        }
        let Some((pid, birth)) = record.supervisor else {
            return Err(refused(job.id(), "its launcher identity is missing"));
        };
        let parent = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get() as u32);
        if parent != Some(pid)
            || !crate::machine::procs::running(pid, birth).map_err(|why| refused(job.id(), &why))?
        {
            return Err(refused(
                job.id(),
                "this process is not the launcher's direct worker",
            ));
        }
        Ok(())
    }

    pub(crate) fn record_job_without_launch(
        &self,
        registration: &Registration,
        why: String,
    ) -> Result<Job> {
        let a = self.admission()?;
        let Some((ledger, job)) = self.granted_job(registration)? else {
            return Err(refused(&registration.run, "its job record disappeared"));
        };
        let record = self.registered_launch(registration)?;
        if !pristine_launch(&record, registration) {
            return Err(refused(job.id(), "a launch may already own this grant"));
        }
        ledger.advance_job(
            &a,
            job.id(),
            job.invocation(),
            Move::NoLaunch(registration, why),
        )
    }

    /// Persist the result while the starter still holds the charge from verified settlement.
    pub(crate) fn record_job_retirement(
        &self,
        registration: &Registration,
        receipt: &str,
        proof: &crate::Finished,
        report: Verdict,
    ) -> Result<Job> {
        let lease = self.read_lease(&self.lease_path(&registration.run))?;
        let report = if report == Verdict::Pass
            && lease.is_some_and(|lease| lease.ticket.output_bindings.produces.is_some())
        {
            Verdict::Unjudged("the producer has no committed shared output".into())
        } else {
            report
        };
        self.record_settled_job(
            registration,
            receipt,
            Move::Complete(registration, report, proof),
            || Ok(()),
        )
    }

    pub(crate) fn record_output_publication(
        &self,
        registration: &Registration,
        receipt: &str,
        proof: &crate::Finished,
        commit: crate::jobs::output::OutputCommit,
    ) -> Result<Job> {
        let lease = self.read_lease(&self.lease_path(&registration.run))?;
        if !lease.is_some_and(|lease| {
            lease.ticket.registration() == *registration
                && lease.ticket.output_bindings.produces.as_ref() == Some(&commit.id)
        }) {
            return Err(refused(
                &registration.run,
                "its exact grant did not declare this publication",
            ));
        }
        let end = self.job_deadline(registration)?;
        crate::bounded_io::within(Some(end), || {
            self.record_settled_job(
                registration,
                receipt,
                Move::Publish(Box::new(commit.clone()), proof),
                || self.verify_output_commit(&commit),
            )
        })
    }

    fn record_settled_job(
        &self,
        registration: &Registration,
        receipt: &str,
        event: Move<'_>,
        verify: impl FnOnce() -> Result<()>,
    ) -> Result<Job> {
        let (ledger, previous) = self.settling_job(registration, receipt)?;
        ledger.move_staged_job(previous, event, |_| {
            self.settling_job(registration, receipt)?;
            verify()
        })
    }

    fn settling_job(
        &self,
        registration: &Registration,
        receipt: &str,
    ) -> Result<(&JobLedger, Job)> {
        let Some((ledger, job)) = self.granted_job(registration)? else {
            return Err(refused(&registration.run, "its job record disappeared"));
        };
        let record = self.registered_launch(registration)?;
        if record.stage != Stage::Ended || record.ack.as_deref() != Some(receipt) {
            return Err(refused(
                job.id(),
                "the retirement proof does not own this launch",
            ));
        }
        Ok((ledger, job))
    }

    /// Bind the exact registration and resolved grant while admission still owns the lease.
    pub(crate) fn prepare_job_grant(
        &self,
        a: &Admission,
        job: &Job,
        lease: &model::Lease,
    ) -> Result<OwnedGrant> {
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(lease.run(), "the job ledger is not active"))?;
        ledger.require_open(a, job.invocation())?;
        let grant = OwnedGrant {
            registration: lease.ticket.registration(),
            grant: lease.grant,
        };
        ledger.advance_job(
            a,
            job.id(),
            job.invocation(),
            Move::PrepareGrant(grant.clone()),
        )?;
        Ok(grant)
    }

    /// Authorize only the exact grant whose physical lease is now under lock.
    pub(crate) fn publish_job_grant(
        &self,
        a: &Admission,
        job: &Job,
        grant: &OwnedGrant,
    ) -> Result<()> {
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(job.id(), "the job ledger is not active"))?;
        ledger.require_open(a, job.invocation())?;
        self.registered_launch(&grant.registration)?;
        ledger.advance_job(a, job.id(), job.invocation(), Move::Grant(grant))?;
        Ok(())
    }

    /// Settle the exact lost job before removing any of its physical ownership evidence.
    pub(super) fn recover_dead_job_lease(
        &self,
        a: &Admission,
        path: &Path,
        run: &RunId,
    ) -> Result<()> {
        let Some(ledger) = self.jobs() else {
            return Ok(());
        };
        let Some(job) = ledger.stored_job(run)? else {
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
        let proof = if pristine_launch(&record, &registration) {
            Recovery::UnpublishedLaunch
        } else {
            Recovery::Retired
        };
        ledger.move_record(a, job, Move::Recover(&registration, proof))?;
        Ok(())
    }
}

pub(super) fn pristine_launch(record: &LaunchRecord, registration: &Registration) -> bool {
    let mut empty = LaunchRecord::admitted();
    empty.boot_id.clone_from(&record.boot_id);
    empty.registered = Some(registration.seq);
    record.boot_id.is_some() && *record == empty
}

pub(super) fn refused(id: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("job {id} cannot run because {why}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reopening_a_job_retains_its_phase_and_refuses_a_foreign_invocation() {
        let dir = tempfile::tempdir().expect("private ledger");
        let v1 = Store::at(dir.path()).expect("legacy ledger");
        let ledger = v1.activate_jobs().expect("job ledger");
        let invocation = ledger
            .register_invocation(RunId::new("invocation").unwrap(), dir.path())
            .unwrap();
        let id = RunId::new("leaf").expect("job");
        let job = ledger
            .register_job(
                id.clone(),
                invocation.clone(),
                "sealed-input".into(),
                Instant::now() + Duration::from_secs(20),
            )
            .expect("publish");
        assert_eq!(job.phase(), &Phase::Blocked);
        drop(ledger);

        let ledger = v1.activate_jobs().expect("reopen");
        let another = Registration {
            seq: invocation.seq + 1,
            ..invocation.clone()
        };
        assert!(ledger.ready_job(&id, &another).is_err());
        let job = ledger.ready_job(&id, &invocation).expect("right owner");
        assert_eq!(job.input(), "sealed-input");
        assert_eq!(job.phase(), &Phase::Waiting);
        assert!(ledger.ready_job(&id, &invocation).is_err());
    }
    #[test]
    fn a_job_from_an_older_boot_cannot_become_runnable() {
        let dir = tempfile::tempdir().expect("private ledger");
        let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
        let invocation = ledger
            .register_invocation(RunId::new("invocation").unwrap(), dir.path())
            .unwrap();
        let id = RunId::new("old-leaf").unwrap();
        let job = Job::new(
            id.clone(),
            invocation.clone(),
            "sealed-input".into(),
            "00000000-0000-0000-0000-000000000000".into(),
            boot_ms() + 20_000,
        );
        let path = ledger.job_path(&id);
        publish_new(&path, &encode(&path, &job).unwrap()).expect("previous-boot record");
        let fault = ledger.ready_job(&id, &invocation).unwrap_err();
        assert!(fault.cause.contains("previous boot"), "{fault}");
    }
}
