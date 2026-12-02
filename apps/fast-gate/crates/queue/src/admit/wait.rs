//! Admission mode and the deadline shared by a job's wait and launch.

use crate::jobs::lifecycle::Job;
use crate::model::RunId;
use crate::store::{Admission, Store};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::time::{Duration, Instant};

/// Whether a run that does not fit now waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Wait, checking again every `poll`.
    Yes { poll: Duration },
    /// Wait for the job's turn until its absolute deadline.
    Until(Instant),
    /// Exit 3 with the run's place, for an agent that would rather do other work first.
    No,
}

impl Wait {
    /// How often a waiting run checks the queue again. A freed lease is seen within this.
    pub const POLL: Duration = Duration::from_millis(100);

    pub fn yes() -> Self {
        Self::Yes { poll: Self::POLL }
    }

    pub(super) fn deadline(self) -> Option<Instant> {
        match self {
            Self::Until(at) => Some(at),
            Self::No | Self::Yes { .. } => None,
        }
    }

    pub(super) fn poll(self) -> Option<Duration> {
        match self {
            Self::No => None,
            Self::Yes { poll } => Some(poll),
            Self::Until(at) => Some(at.saturating_duration_since(Instant::now()).min(Self::POLL)),
        }
    }

    pub(super) fn check(self, run: &RunId) -> fast_gate_diag::Result<()> {
        if self.deadline().is_some_and(|at| Instant::now() >= at) {
            return Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("job {run}: the admission deadline expired"),
            )));
        }
        Ok(())
    }
}

/// The same planner handles ordinary runs and jobs. A job carries its frozen wait identity.
#[derive(Clone, Copy)]
pub(super) enum WaitFor<'a> {
    Run(Wait, Option<&'a crate::launch::Interrupt>),
    Job {
        job: &'a Job,
        deadline: Instant,
        interrupt: Option<&'a crate::launch::Interrupt>,
    },
}

impl<'a> WaitFor<'a> {
    pub(super) fn mode(self) -> Wait {
        match self {
            Self::Run(wait, _) => wait,
            Self::Job { deadline, .. } => Wait::Until(deadline),
        }
    }

    pub(super) fn check(self, run: &RunId) -> fast_gate_diag::Result<()> {
        let interrupt = match self {
            Self::Run(_, interrupt) | Self::Job { interrupt, .. } => interrupt,
        };
        if interrupt.is_some_and(crate::launch::Interrupt::requested) {
            return Err(super::cancelled(run));
        }
        self.mode().check(run)
    }

    pub(super) fn admission(self, store: &Store, run: &RunId) -> fast_gate_diag::Result<Admission> {
        self.check(run)?;
        let locked = match self.mode().deadline() {
            Some(at) => store.admission_until_checked(at, &|| self.check(run)),
            None => store.admission(),
        };
        self.check(run)?;
        locked
    }

    pub(super) fn job(self) -> Option<&'a Job> {
        match self {
            Self::Run(..) => None,
            Self::Job { job, .. } => Some(job),
        }
    }
}
