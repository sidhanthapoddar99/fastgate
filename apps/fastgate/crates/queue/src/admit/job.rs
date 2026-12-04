//! The ready-ticket API for coordinators submitting independent jobs.

use super::pending::{Pending, Step};
use super::wait::fixture_cutoff;
use super::{Queue, Request, WaitFor, check_ask, job_admission};
use crate::jobs::lifecycle::{AdmittedJob, Job};
use crate::jobs::output::JobOutputs;
use crate::launch::Interrupt;
use crate::model::Registration;
use crate::schedule::Verdict;
use fastgate_diag::Result;
use std::time::{Duration, Instant};

/// A published ticket. Keep the handle and poll it until it grants or settles. Dropping it
/// withdraws the ticket. A logical job that is still ready can then submit a new registration.
#[must_use]
pub struct QueuedJob {
    registration: Registration,
    state: Box<Queued>,
}

struct Queued {
    queue: Queue,
    ready: Job,
    deadline: Instant,
    pending: Pending,
}

impl std::fmt::Debug for QueuedJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueuedJob")
            .field("registration", &self.registration)
            .finish_non_exhaustive()
    }
}

/// One admission attempt. Only the owning handle may turn a ticket into a lease.
#[derive(Debug)]
pub enum JobAdmission {
    Waiting {
        job: QueuedJob,
        reason: Verdict,
        retry_after: Duration,
    },
    Granted(AdmittedJob),
    NotRun(Job),
}

impl QueuedJob {
    /// The same physical registration follows this ticket into its eventual lease.
    pub fn registration(&self) -> &Registration {
        &self.registration
    }

    /// The published ceiling includes any additional width funded for shared outputs.
    pub fn threads_max(&self) -> u32 {
        self.state.pending.ticket.ask.threads_max
    }

    /// Run one admission check. A job waiting for resources returns its handle to the caller.
    pub fn poll(self) -> Result<JobAdmission> {
        self.poll_with(None)
    }

    pub fn poll_observed(self, interrupt: &Interrupt) -> Result<JobAdmission> {
        self.poll_with(Some(interrupt))
    }

    fn poll_with(mut self, interrupt: Option<&Interrupt>) -> Result<JobAdmission> {
        match self.attempt(interrupt) {
            Ok(Step::Granted(lease)) => Ok(JobAdmission::Granted(AdmittedJob(lease))),
            Ok(Step::Waits(reason, retry_after)) => Ok(JobAdmission::Waiting {
                job: self,
                reason,
                retry_after,
            }),
            Err(fault) => {
                let store = &self.state.queue.store;
                let job = store
                    .finish_waiting_job(&self.registration, &fault.cause)
                    .map_err(|proof| Box::new((*fault).note(proof.cause)))?;
                Ok(JobAdmission::NotRun(job))
            }
        }
    }

    fn attempt(&mut self, interrupt: Option<&Interrupt>) -> Result<Step> {
        self.state.queue.attempt(
            &mut self.state.pending,
            WaitFor::Job {
                job: &self.state.ready,
                deadline: self.state.deadline,
                interrupt,
            },
        )
    }
}

impl Queue {
    /// Grant one job an owned share, bound to its frozen invocation.
    pub fn admit_job(
        &self,
        req: Request,
        job: &Job,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<AdmittedJob> {
        self.take_job(req, job, None, waiting)
    }

    pub fn admit_job_observed(
        &self,
        req: Request,
        job: &Job,
        interrupt: &crate::launch::Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<AdmittedJob> {
        self.take_job(req, job, Some(interrupt), waiting)
    }

    fn take_job(
        &self,
        req: Request,
        job: &Job,
        interrupt: Option<&crate::launch::Interrupt>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<AdmittedJob> {
        let mut queued = self.publish_job(req, job, interrupt, JobOutputs::default())?;
        loop {
            match queued.attempt(interrupt)? {
                Step::Granted(lease) => return Ok(AdmittedJob(lease)),
                Step::Waits(reason, poll) => {
                    waiting(&reason);
                    std::thread::sleep(poll);
                }
            }
        }
    }

    /// Publish a ready job's locked ticket and return before waiting for resources.
    pub fn submit_job(&self, req: Request, ready: &Job) -> Result<QueuedJob> {
        self.publish_job(req, ready, None, JobOutputs::default())
    }

    /// Publish exactly the producer or reader job associated with the frozen generation.
    pub fn submit_job_with_outputs(
        &self,
        request: Request,
        ready: &Job,
        uses: JobOutputs<'_>,
    ) -> Result<QueuedJob> {
        self.publish_job(request, ready, None, uses)
    }

    fn publish_job(
        &self,
        mut req: Request,
        ready: &Job,
        interrupt: Option<&Interrupt>,
        uses: JobOutputs<'_>,
    ) -> Result<QueuedJob> {
        let deadline = self.job_deadline(&req, ready)?;
        self.store.apply_output_request(&mut req, ready, uses)?;
        let waiting_for = WaitFor::Job {
            job: ready,
            deadline,
            interrupt,
        };
        let pending = self.publish(req, None, waiting_for, uses.into())?;
        Ok(QueuedJob {
            registration: pending.ticket.registration(),
            state: Box::new(Queued {
                queue: self.clone(),
                ready: ready.clone(),
                deadline,
                pending,
            }),
        })
    }

    fn job_deadline(&self, req: &Request, job: &Job) -> Result<Instant> {
        check_ask(&req.ask)?;
        if &req.run != job.id() {
            return Err(job_admission(job, "the request names a different job"));
        }
        let deadline = job
            .deadline()
            .ok_or_else(|| job_admission(job, "its deadline expired"))?;
        if self.parent.is_none() && self.enclosing()?.is_some() {
            return Err(job_admission(job, "it needs a verified child allocation"));
        }
        Ok(fixture_cutoff()?.map_or(deadline, |cutoff| deadline.min(cutoff)))
    }
}
