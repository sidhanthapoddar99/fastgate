//! Job results require an owned lease and the verified retirement of its actual launcher.

use super::{Finished, Interrupt, Launch, StartWait, Started, ack_name};
use crate::Lease;
use crate::jobs::lifecycle::{AdmittedJob, Job, Verdict};
use crate::model::Registration;
use crate::scope::Slice;
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

impl AdmittedJob {
    /// Launch this exact lease under the job deadline. The caller supplies its verified input
    /// identity, which must match the frozen job before the launcher is created.
    pub fn launch(
        &mut self,
        input: &str,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
    ) -> fast_gate_diag::Result<Launch> {
        let deadline = self.0.store.job_deadline(&self.grant().registration)?;
        self.0.launch_with_creator(
            argv,
            StartWait::Until(deadline),
            Some(input),
            setup,
            Slice::create,
        )
    }
}

impl AdmittedJob {
    /// Record a grant that was never submitted to a launcher. A launch with uncertain
    /// ownership must go through recovery before its grant can be judged.
    pub fn finish_unstarted(self, why: String) -> Result<Job> {
        let registration = self.grant().registration;
        let result = self.0.store.record_job_without_launch(&registration, why)?;
        self.release_after(result)
    }

    fn release_after(self, result: Job) -> Result<Job> {
        let store = self.0.store.root().to_path_buf();
        self.0
            .release()
            .map_err(|e| crate::store::io(&store, "released", &e))?;
        Ok(result)
    }

    pub fn retire(self, launcher: Started) -> Result<RetiredJob> {
        self.retire_with(launcher, |launcher| launcher.wait_job(None, |_| {}))
    }

    pub fn retire_observed(
        self,
        launcher: Started,
        interrupt: &Interrupt,
        observe: impl FnMut(&Path),
    ) -> Result<RetiredJob> {
        self.retire_with(launcher, |launcher| {
            launcher.wait_job(Some(interrupt), observe)
        })
    }

    fn retire_with(
        self,
        launcher: Started,
        wait: impl FnOnce(Started) -> Result<Finished>,
    ) -> Result<RetiredJob> {
        let registration = self.grant().registration;
        if launcher.registration != registration
            || !launcher.owns
            || launcher.store.root() != self.0.store.root()
        {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "job {} cannot use another launcher's retirement proof",
                    registration.run
                ),
            )
            .into());
        }
        let receipt = launcher.ack.clone();
        let group = launcher.slice.is_none();
        let finished = wait(launcher)?;
        Ok(RetiredJob {
            job: self,
            receipt,
            group,
            finished,
        })
    }
}

/// The starter still holds the lease. Only an exact, verified retirement creates this value.
#[derive(Debug)]
#[must_use = "the job still needs a recorded outcome"]
pub struct RetiredJob {
    job: AdmittedJob,
    receipt: PathBuf,
    group: bool,
    finished: Finished,
}

impl RetiredJob {
    pub fn finished(&self) -> &Finished {
        &self.finished
    }

    /// Record the judged worker report before returning the work grant to the queue.
    pub fn finish(self, verdict: Verdict) -> Result<Job> {
        let registration = self.job.grant().registration;
        let result = self.job.0.store.record_job_retirement(
            &registration,
            ack_name(&self.receipt),
            &self.finished,
            verdict,
        )?;
        super::wait::remove_receipt(&self.receipt, self.group);
        self.job.release_after(result)
    }
}

impl Lease {
    /// Fence new jobs while this already verified worker resolves its first failure.
    pub fn close_after_case_failure(&self, invocation: &Registration) -> Result<()> {
        let registration = self.record().ticket.registration();
        if !self.is_inherited() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("job {} is not an inherited worker", registration.run),
            )
            .into());
        }
        self.store.activate_jobs()?.close_invocation(
            invocation,
            crate::jobs::invocation::Close::FailFast(registration),
        )
    }

    /// The leaf worker must own this handoff in its real enclosing lease.
    pub fn verify_job_worker(
        &self,
        registration: &Registration,
        invocation: &Registration,
        input: &str,
    ) -> Result<()> {
        if !self.is_inherited() || self.record().ticket.registration() != *registration {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("job {} has no matching enclosing grant", registration.run),
            )
            .into());
        }
        self.store
            .verify_job_worker(registration, invocation, input)
    }
}
