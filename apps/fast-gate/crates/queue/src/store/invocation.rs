//! Invocation ownership and close are checked under the same lock as job admission.

use super::activation::{durable, encode, publish_new};
use super::job_record::refused;
use super::{Admission, JobLedger, boot_id, check_dir, identity, io, read_small};
use crate::jobs::invocation::{Close, Invocation, Move, Phase};
use crate::jobs::lifecycle::Phase as JobPhase;
use crate::machine::procs;
use crate::model::{Registration, RunId};
use fast_gate_diag::Result;
use fast_gate_home::atomic;
use std::path::{Path, PathBuf};

mod recovery;

impl JobLedger {
    /// Register the current coordinator and pin its checkout before creating jobs.
    pub fn register_invocation(&self, run: RunId, checkout: &Path) -> Result<Registration> {
        let checkout = checkout
            .canonicalize()
            .map_err(|e| io(checkout, "resolved", &e))?;
        check_dir(&checkout)?;
        let coordinator = procs::this_process()?;
        let a = self.admission()?;
        let registration = Registration {
            run,
            seq: self.store()?.next_seq(&a)?,
        };
        let inode = identity(&checkout)?;
        let path = self.invocation_path(&registration.run);
        let invocation = Invocation::open(
            registration.clone(),
            boot_id()?.into(),
            coordinator,
            checkout,
            inode,
        );
        publish_new(&path, &encode(&path, &invocation)?)?;
        Ok(registration)
    }

    /// Commit a fence against grants and final handoffs. The fence does not prove retirement.
    pub fn close_invocation(&self, registration: &Registration, cause: Close) -> Result<()> {
        let a = self.admission()?;
        let mut invocation = self.invocation(registration)?;
        if let Close::FailFast(trigger) = &cause
            && invocation.phase() == &Phase::Open
        {
            self.verify_failure_trigger(&a, registration, trigger)?;
        }
        self.close_record(&mut invocation, cause)
    }

    /// Read the first verified failure fence while the triggering worker still owns its grant.
    pub fn failure_trigger(&self, registration: &Registration) -> Result<Option<Registration>> {
        let _a = self.admission()?;
        let invocation = self.invocation(registration)?;
        Ok(match invocation.phase() {
            Phase::Closing(Close::FailFast(trigger)) => Some(trigger.clone()),
            _ => None,
        })
    }

    fn verify_failure_trigger(
        &self,
        a: &Admission,
        invocation: &Registration,
        trigger: &Registration,
    ) -> Result<()> {
        let job = self.read_job(a, &trigger.run, invocation)?;
        let record = self.store()?.registered_launch(trigger)?;
        if !matches!(job.phase(), JobPhase::Running(grant) if grant.registration == *trigger)
            || record.stage != super::Stage::Running
        {
            return Err(refused(
                &trigger.run,
                "the failure trigger never confirmed exec",
            ));
        }
        Ok(())
    }

    pub(super) fn register_member(
        &self,
        _: &Admission,
        invocation: &mut Invocation,
        id: &RunId,
    ) -> Result<()> {
        if !invocation.advance(Move::Register(id.clone())) {
            return Err(refused(id, "its invocation already reserved this job ID"));
        }
        self.write_invocation(invocation)
    }

    /// Record retirement of a checkout invocation after all its recorded jobs released their
    /// physical leases. Resource-generating dispatch must first retire its retained claims.
    pub fn drain_invocation(&self, registration: &Registration) -> Result<()> {
        self.recover_outputs(Some(registration));
        let a = self.admission()?;
        let mut invocation = self.invocation(registration)?;
        self.drain_record(&a, &mut invocation)
    }

    pub(super) fn require_open(
        &self,
        _: &Admission,
        registration: &Registration,
    ) -> Result<Invocation> {
        let invocation = self.invocation(registration)?;
        if invocation.phase() != &Phase::Open {
            return Err(refused(&registration.run, "its invocation is closing"));
        }
        self.check_coordinator(invocation)
    }

    /// Return whether the invocation still permits this already authorized registration to run.
    pub(crate) fn stops_job(&self, invocation: &Registration, job: &Registration) -> Result<bool> {
        let invocation = self.invocation(invocation)?;
        if !self.coordinator_live(&invocation)? || !self.checkout_same(&invocation)? {
            return Ok(true);
        }
        Ok(invocation.stops(job))
    }

    pub(super) fn open_job_ticket(&self, registration: &Registration) -> Result<bool> {
        let invocation = self.invocation(registration)?;
        Ok(invocation.phase() == &Phase::Open
            && self.coordinator_live(&invocation)?
            && self.checkout_same(&invocation)?)
    }

    fn coordinator_live(&self, invocation: &Invocation) -> Result<bool> {
        let (pid, start) = invocation.coordinator;
        if pid == 0 || start == 0 {
            return Err(refused(
                &invocation.registration.run,
                "its coordinator identity is incomplete",
            ));
        }
        procs::running(pid, start).map_err(|why| refused(&invocation.registration.run, &why))
    }

    fn checkout_same(&self, invocation: &Invocation) -> Result<bool> {
        Ok(identity(&invocation.checkout)? == invocation.checkout_identity)
    }

    fn check_coordinator(&self, mut invocation: Invocation) -> Result<Invocation> {
        if !self.coordinator_live(&invocation)? {
            self.close_record(&mut invocation, Close::CoordinatorLost)?;
            return Err(refused(
                &invocation.registration.run,
                "its coordinator is gone",
            ));
        }
        if !self.checkout_same(&invocation)? {
            self.close_record(
                &mut invocation,
                Close::Stop("its checkout changed identity".into()),
            )?;
            return Err(refused(
                &invocation.registration.run,
                "its checkout changed identity",
            ));
        }
        Ok(invocation)
    }

    fn close_record(&self, invocation: &mut Invocation, cause: Close) -> Result<()> {
        if invocation.advance(Move::Close(cause)) {
            self.write_invocation(invocation)?;
        }
        Ok(())
    }

    fn write_invocation(&self, invocation: &Invocation) -> Result<()> {
        let path = self.invocation_path(&invocation.registration.run);
        let bytes = encode(&path, invocation)?;
        durable(&path, atomic::write(&path, &bytes)?)
    }

    fn invocation(&self, registration: &Registration) -> Result<Invocation> {
        let record = self.stored_invocation(registration)?;
        if record.boot != boot_id()? {
            return Err(refused(&registration.run, "its invocation boot changed"));
        }
        Ok(record)
    }

    fn stored_invocation(&self, registration: &Registration) -> Result<Invocation> {
        let path = self.invocation_path(&registration.run);
        let Some(bytes) = read_small(&path)? else {
            return Err(refused(
                &registration.run,
                "its invocation record is missing",
            ));
        };
        let record: Invocation =
            serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if record.registration != *registration {
            return Err(refused(
                &registration.run,
                "its invocation registration changed",
            ));
        }
        Ok(record)
    }

    fn invocation_path(&self, id: &RunId) -> PathBuf {
        self.root().join(format!("invocation-{id}.json"))
    }
}

#[cfg(test)]
mod tests;
