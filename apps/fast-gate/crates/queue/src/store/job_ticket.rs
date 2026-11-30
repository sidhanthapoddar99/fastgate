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
        if self
            .read_lease(&self.lease_path(&registration.run))?
            .is_none()
        {
            return Ok(false);
        }
        if self.granted_job(registration)?.is_none() {
            return Err(refused(&registration.run, "its job grant is missing"));
        }
        Ok(true)
    }

    /// Retire a published ticket only after proving that it never obtained a grant.
    pub(crate) fn finish_waiting_job(
        &self,
        a: &Admission,
        registration: &Registration,
        why: &str,
    ) -> Result<Job> {
        let run = &registration.run;
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the job ledger is not active"))?;
        let job = ledger
            .read_job_record(run)?
            .ok_or_else(|| refused(run, "its job record is missing"))?;
        let exact = self.read_ticket(run)?.is_some_and(|ticket| {
            ticket.registration() == *registration
                && ticket.deadline_tick == Some(job.deadline_tick())
        });
        if !exact {
            return Err(refused(run, "its queued registration changed"));
        }
        if matches!(job.result(), Some(Verdict::NotRun(_))) {
            return Ok(job);
        }
        if job.phase() != &Phase::Waiting
            || self.read_lease(&self.lease_path(run))?.is_some()
            || self.launch_record(run)?.is_some()
        {
            return Err(refused(run, "its non-start could not be verified"));
        }
        ledger.move_record(a, job, Move::Close(why.into()))
    }
}
