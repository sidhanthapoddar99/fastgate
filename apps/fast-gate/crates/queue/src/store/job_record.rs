//! Every job transition reads and writes its record under the verified v2 admission lock.

use super::JobLedger;
use super::activation::{durable, encode, publish_new};
use super::{boot_id, io, read_small};
use crate::jobs::lifecycle::{Job, Move};
use crate::model::{Registration, RunId, boot_ms};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use fast_gate_home::atomic;
use std::path::PathBuf;

impl JobLedger {
    pub fn register_job(
        &self,
        id: RunId,
        invocation: Registration,
        input: String,
        deadline_ms: u64,
    ) -> Result<Job> {
        let _a = self.admission()?;
        if invocation.seq == 0 || input.is_empty() || deadline_ms <= boot_ms() {
            return Err(refused(
                &id,
                "its invocation, input or deadline could not be verified",
            ));
        }
        let path = self.job_path(&id);
        let job = Job::new(id, invocation, input, boot_id()?.into(), deadline_ms);
        let bytes = encode(&path, &job)?;
        publish_new(&path, &bytes)?;
        Ok(job)
    }

    /// Observe or authorize the next phase while holding admission. A refused move keeps the
    /// record unchanged so a stale worker cannot alter a later job's result.
    pub fn advance_job(
        &self,
        id: &RunId,
        invocation: &Registration,
        event: Move<'_>,
    ) -> Result<Job> {
        let _a = self.admission()?;
        let path = self.job_path(id);
        let Some(bytes) = read_small(&path)? else {
            return Err(refused(id, "its job record is missing"));
        };
        let mut job: Job =
            serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if job.id() != id || job.invocation() != invocation {
            return Err(refused(id, "its job record belongs to another invocation"));
        }
        if !job.on_boot(boot_id()?) {
            return Err(refused(id, "the job belongs to a previous boot"));
        }
        if !job.advance(event, boot_ms()) {
            return Err(refused(
                id,
                "the phase, registration or deadline refused the transition",
            ));
        }
        let bytes = encode(&path, &job)?;
        durable(&path, atomic::write(&path, &bytes)?)?;
        Ok(job)
    }

    fn job_path(&self, id: &RunId) -> PathBuf {
        self.root().join(format!("job-{id}.json"))
    }
}

fn refused(id: &RunId, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("job {id} cannot run because {why}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::lifecycle::Phase;
    use crate::store::Store;

    #[test]
    fn reopening_a_job_retains_its_phase_and_refuses_a_foreign_invocation() {
        let dir = tempfile::tempdir().expect("private ledger");
        let v1 = Store::at(dir.path()).expect("legacy ledger");
        let ledger = v1.activate_jobs().expect("job ledger");
        let invocation = Registration {
            run: RunId::new("invocation").expect("invocation"),
            seq: 1,
        };
        let id = RunId::new("leaf").expect("job");
        let job = ledger
            .register_job(
                id.clone(),
                invocation.clone(),
                "sealed-input".into(),
                boot_ms() + 20_000,
            )
            .expect("publish");
        assert_eq!(job.phase(), &Phase::Blocked);
        drop(ledger);

        let ledger = v1.activate_jobs().expect("reopen");
        let another = Registration {
            seq: 2,
            ..invocation.clone()
        };
        assert!(ledger.advance_job(&id, &another, Move::Ready).is_err());
        let job = ledger
            .advance_job(&id, &invocation, Move::Ready)
            .expect("right owner");
        assert_eq!(job.input(), "sealed-input");
        assert_eq!(job.phase(), &Phase::Waiting);
        assert!(ledger.advance_job(&id, &invocation, Move::Ready).is_err());
    }
    #[test]
    fn a_job_from_an_older_boot_cannot_become_runnable() {
        let dir = tempfile::tempdir().expect("private ledger");
        let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
        let invocation = Registration {
            run: RunId::new("invocation").unwrap(),
            seq: 1,
        };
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
        let fault = ledger
            .advance_job(&id, &invocation, Move::Ready)
            .unwrap_err();
        assert!(fault.cause.contains("previous boot"), "{fault}");
    }
}
