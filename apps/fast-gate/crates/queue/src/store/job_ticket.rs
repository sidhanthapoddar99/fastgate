//! Close a waiter or cancel its exact physical grant under admission.

use super::job_record::refused;
use super::{Admission, Store};
use crate::jobs::lifecycle::{Job, Move, Phase, Verdict};
use crate::model::Registration;
use fast_gate_diag::Result;

impl Store {
    pub(crate) fn has_exact_job_grant(
        &self,
        _: &Admission,
        registration: &Registration,
    ) -> Result<bool> {
        let run = &registration.run;
        let Some(actual) = self.read_lease(&self.lease_path(run))? else {
            return Ok(false);
        };
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the job ledger is not active"))?;
        let job = ledger
            .read_job_record(run)?
            .ok_or_else(|| refused(run, "its job record is missing"))?;
        if job.publishing_or_granted().is_none_or(|expected| {
            expected.registration != *registration
                || actual.ticket.registration() != *registration
                || actual.grant != expected.grant
        }) {
            return Err(refused(
                run,
                "its physical lease does not match the job's grant",
            ));
        }
        Ok(true)
    }

    /// Retire a published ticket only after proving that it never obtained a grant.
    pub(crate) fn finish_waiting_job(&self, registration: &Registration, why: &str) -> Result<Job> {
        let run = &registration.run;
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the job ledger is not active"))?;
        let job = ledger
            .read_job_record(run)?
            .ok_or_else(|| refused(run, "its job record is missing"))?;
        let check = || self.verify_waiting_ticket(registration, &job);
        check()?;
        if matches!(job.result(), Some(Verdict::NotRun(_))) {
            return Ok(job);
        }
        ledger.move_staged_job(job.clone(), Move::Close(why.into()), |_| check())
    }

    fn verify_waiting_ticket(&self, registration: &Registration, job: &Job) -> Result<()> {
        let run = &registration.run;
        let exact = self.read_ticket(run)?.is_some_and(|ticket| {
            ticket.registration() == *registration
                && ticket.deadline_tick == Some(job.deadline_tick())
        });
        if !exact {
            return Err(refused(run, "its queued registration changed"));
        }
        if !matches!(job.result(), Some(Verdict::NotRun(_)))
            && (job.phase() != &Phase::Waiting
                || self.read_lease(&self.lease_path(run))?.is_some()
                || self.launch_record(run)?.is_some())
        {
            return Err(refused(run, "its non-start could not be verified"));
        }
        Ok(())
    }
}
