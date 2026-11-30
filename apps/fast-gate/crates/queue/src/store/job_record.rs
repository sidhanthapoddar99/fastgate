//! Every job transition reads and writes its record under the verified v2 admission lock.

use super::activation::{durable, encode, publish_new};
use super::{Admission, JobLedger, Store, StoreKind};
use super::{boot_id, io, read_small};
use crate::jobs::lifecycle::{Job, Move, OwnedGrant, Phase};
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
        self.require_open(&a, &invocation)?;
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
        let mut job = self.read_job(a, id, invocation)?;
        if !job.advance(event, boot_ms()) {
            return Err(refused(
                id,
                "the phase, registration or deadline refused the transition",
            ));
        }
        let path = self.job_path(id);
        let bytes = encode(&path, &job)?;
        durable(&path, atomic::write(&path, &bytes)?)?;
        Ok(job)
    }

    /// Read the phase under admission to check the caller's exact invocation.
    pub fn job(&self, id: &RunId, invocation: &Registration) -> Result<Job> {
        let a = self.admission()?;
        self.read_job(&a, id, invocation)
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

    fn read_job_record(&self, id: &RunId) -> Result<Option<Job>> {
        let path = self.job_path(id);
        let Some(bytes) = read_small(&path)? else {
            return Ok(None);
        };
        let job: Job = serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if job.id() != id || !job.on_boot(boot_id()?) {
            return Err(refused(
                id,
                "its job ID changed or it belongs to a previous boot",
            ));
        }
        Ok(Some(job))
    }

    fn job_path(&self, id: &RunId) -> PathBuf {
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
        ledger.stops_job(job.invocation(), registration)
    }

    /// Bind the exact registration and resolved grant while admission still owns the lease.
    pub(crate) fn record_job_grant(
        &self,
        a: &Admission,
        job: &Job,
        lease: &model::Lease,
    ) -> Result<()> {
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(lease.run(), "the job ledger is not active"))?;
        ledger.require_open(a, job.invocation())?;
        ledger.advance_job(
            a,
            lease.run(),
            job.invocation(),
            Move::Grant(OwnedGrant {
                registration: lease.ticket.registration(),
                grant: lease.grant,
            }),
        )?;
        Ok(())
    }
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
