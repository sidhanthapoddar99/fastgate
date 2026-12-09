//! Identity and cancellation fences for older invocations.

use super::job_record::refused;
use super::{Admission, Store, boot_id, identity_now, io, read_small};
use crate::jobs::invocation::{Close, Invocation, Move, Phase};
use crate::machine::procs;
use crate::records::{durable, encode, read};
use fastgate_base::RunId;
use fastgate_base::fs::atomic;
use fastgate_diag::Result;
use fastgate_schedule::model::Registration;
use std::path::PathBuf;

mod recovery;

impl Store {
    /// Return whether the invocation still permits this already authorized registration to run.
    pub(crate) fn stops_job(&self, invocation: &Registration, job: &Registration) -> Result<bool> {
        let invocation = self.invocation(invocation)?;
        if invocation.stops(job) || !self.coordinator_live(&invocation)? {
            return Ok(true);
        }
        match Self::checkout_same(&invocation) {
            Ok(same) => Ok(!same),
            // An unreadable-at-deadline checkout cannot authorize another startup attempt.
            // This is a stop decision only. The launcher still needs verified retirement.
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Ok(true),
            Err(e) => Err(io(&invocation.checkout, "read", &e)),
        }
    }

    pub(super) fn invocation_open_for_ticket(&self, registration: &Registration) -> Result<bool> {
        let invocation = self.invocation(registration)?;
        Ok(invocation.phase() == &Phase::Open
            && self.coordinator_live(&invocation)?
            && Self::checkout_same(&invocation)
                .map_err(|e| io(&invocation.checkout, "read", &e))?)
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

    fn checkout_same(invocation: &Invocation) -> std::io::Result<bool> {
        let path = invocation.checkout.clone();
        let expected = invocation.checkout_identity;
        crate::bounded_io::with_deadline(move || Ok(identity_now(&path)? == expected))
    }

    fn close_record(&self, invocation: &mut Invocation, cause: Close) -> Result<()> {
        if invocation.advance(Move::Close(cause)) {
            self.write_invocation(invocation)?;
        }
        Ok(())
    }

    fn write_invocation(&self, invocation: &Invocation) -> Result<()> {
        let path = self.invocation_path(&invocation.registration.run);
        let bytes = encode(&path, invocation, "encoded")?;
        durable(&path, atomic::write(&path, &bytes)?)
    }

    fn invocation(&self, registration: &Registration) -> Result<Invocation> {
        let record = self.stored_invocation(registration)?;
        if record.boot != boot_id()? {
            return Err(refused(&registration.run, "its invocation boot changed"));
        }
        Ok(record)
    }

    pub(super) fn stored_invocation(&self, registration: &Registration) -> Result<Invocation> {
        let path = self.invocation_path(&registration.run);
        let Some(record) = read::<Invocation>(&path)? else {
            return Err(refused(
                &registration.run,
                "its invocation record is missing",
            ));
        };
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
