//! Job results require an owned lease and the verified retirement of its actual launcher.

use super::{Ended, Finished, Interrupt, Launch, LaunchBinding, StartWait, Started, ack_name};
use crate::Lease;
use crate::jobs::lifecycle::{AdmittedJob, Job, Verdict};
use crate::model::Registration;
use crate::scope::{MemoryHigh, Slice};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_process::deadline::MonotonicDeadline;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

impl AdmittedJob {
    pub fn fund_output(
        &self,
        id: &crate::jobs::output::GenerationId,
    ) -> Result<crate::store::OutputWriter> {
        self.0.store.fund_output(id, &self.grant().registration)
    }

    /// Launch this exact lease under the job deadline. The caller supplies its verified input
    /// identity, which must match the frozen job before the launcher is created.
    pub fn launch(
        &mut self,
        input: &str,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        self.launch_with_high(input, argv, setup, MemoryHigh::Unlimited)
    }

    /// Keep the job's own page-cache reclaim below its hard cap.
    pub fn launch_gate(
        &mut self,
        input: &str,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
    ) -> Result<Launch> {
        if !self.0.has_owned_scope() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "a gate job requires its own systemd scope",
            )
            .into());
        }
        self.launch_with_high(input, argv, setup, MemoryHigh::Gate)
    }

    fn launch_with_high(
        &mut self,
        input: &str,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
        memory_high: MemoryHigh,
    ) -> Result<Launch> {
        let deadline = self.0.store.job_deadline(&self.grant().registration)?;
        let cutoff =
            MonotonicDeadline::from_instant(deadline).ok_or_else(super::watch::clock_limit)?;
        self.0.launch_configured(
            argv,
            StartWait::Until(cutoff),
            setup,
            |slice: &Slice, ack, bytes, weight| match memory_high {
                MemoryHigh::Unlimited => slice.create(ack, bytes, weight),
                MemoryHigh::Gate => slice.create_gate(ack, bytes, weight),
            },
            LaunchBinding {
                job_input: Some(input),
                memory_high,
                ..LaunchBinding::default()
            },
        )
    }
}

impl AdmittedJob {
    /// Record a pristine grant or a reserved launch proved to have retired before exec.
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
        self.retire_with(launcher, |launcher| {
            launcher.wait_job(None, None, |_| {}, None)
        })
    }

    /// An optional independent completion check may corroborate a clean zero exit with max-only
    /// events. It is called only after the owned tree and its final evidence have been verified.
    pub fn retire_observed(
        self,
        launcher: Started,
        interrupt: &Interrupt,
        observe: impl FnMut(&Path),
        complete: Option<&dyn Fn() -> bool>,
    ) -> Result<RetiredJob> {
        self.retire_with(launcher, |launcher| {
            launcher.wait_job(None, Some(interrupt), observe, complete)
        })
    }

    /// The exact supervisor is asked to retire at the payload cutoff. An
    /// unverified retirement leaves its charge in the queue.
    pub fn retire_until(
        self,
        launcher: Started,
        interrupt: &Interrupt,
        cutoff: MonotonicDeadline,
    ) -> Result<RetiredJob> {
        self.retire_with(launcher, |launcher| {
            launcher.wait_job(Some(cutoff), Some(interrupt), |_| {}, None)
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

    /// Place provider setup within the exact retired producer's already charged output root.
    pub fn output_provider_root(
        &self,
        writer: &crate::store::OutputWriter,
    ) -> Result<crate::jobs::output::OutputProviderRoot> {
        if !matches!(self.finished.ended, Ended::Exited(status) if status.success())
            || self.finished.left != 0
        {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the shared output producer did not retire with a clean pass",
            )
            .into());
        }
        self.job
            .0
            .store
            .output_provider_root(writer, &self.job.grant().registration)
    }

    /// Publish one protected output only after the exact producer's clean retirement.
    pub fn finish_output(
        self,
        writer: crate::store::OutputWriter,
        source: &crate::lanes::SourceGrant<'_>,
    ) -> Result<Job> {
        let store = self.job.0.store.clone();
        let who = self.job.0.record().ticket.who.clone();
        let (result, (peak, provider_ram)) = self.finish_output_measured(writer, source)?;
        let _ = store.remember_output_peaks(&who.project, &who.target, peak, provider_ram);
        Ok(result)
    }

    /// Return the verified output measurements to the caller that froze its workload history.
    pub fn finish_output_measured(
        self,
        writer: crate::store::OutputWriter,
        source: &crate::lanes::SourceGrant<'_>,
    ) -> Result<(Job, (u64, u64))> {
        let registration = self.job.grant().registration;
        let store = &self.job.0.store;
        let result = if matches!(self.finished.ended, Ended::Exited(status) if status.success())
            && self.finished.left == 0
        {
            store.prepare_output_publication(&writer, &registration, source)
        } else {
            Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the shared output producer did not retire with a clean pass",
            )
            .into())
        };
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(fault) => {
                self.finish(Verdict::Unjudged(fault.cause.clone()))?;
                return Err(fault);
            }
        };
        let result = store.record_output_publication(
            &registration,
            ack_name(&self.receipt),
            &self.finished,
            prepared.commit,
        )?;
        let peak = prepared.peak;
        let provider_ram = prepared.provider_ram;
        super::wait::remove_receipt(&self.receipt, self.group);
        Ok((self.job.release_after(result)?, (peak, provider_ram)))
    }

    /// Record the judged worker report before returning the work grant to the queue.
    pub fn finish(self, verdict: Verdict) -> Result<Job> {
        let result = self.record(verdict)?;
        super::wait::remove_receipt(&self.receipt, self.group);
        self.job.release_after(result)
    }
    fn record(&self, verdict: Verdict) -> Result<Job> {
        self.job.0.store.record_job_retirement(
            &self.job.grant().registration,
            ack_name(&self.receipt),
            &self.finished,
            verdict,
        )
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
