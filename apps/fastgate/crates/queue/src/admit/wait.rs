//! Admission mode and the deadline shared by a job's wait and launch.

use crate::jobs::lifecycle::Job;
use crate::model::RunId;
use crate::store::{Admission, Store};
use fastgate_diag::{Diagnostic, codes::queue as code};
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

    pub(super) fn for_fixture(self) -> fastgate_diag::Result<Self> {
        if self == Self::No {
            return Ok(self);
        }
        Ok(match fixture_cutoff()? {
            Some(cutoff) => Self::Until(self.deadline().map_or(cutoff, |at| at.min(cutoff))),
            None => self,
        })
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

    fn check(self, run: &RunId, code: &'static fastgate_diag::Code) -> fastgate_diag::Result<()> {
        if self.deadline().is_some_and(|at| Instant::now() >= at) {
            return Err(Box::new(Diagnostic::error(
                code,
                format!("job {run}: the admission deadline expired"),
            )));
        }
        Ok(())
    }
}

/// A fixture bounds admission separately from the execution it is testing.
pub(super) fn fixture_cutoff() -> fastgate_diag::Result<Option<Instant>> {
    if !Store::uses_private_fixture() {
        return Ok(None);
    }
    let Some(value) = std::env::var_os("FG_TEST_ADMISSION_TIMEOUT_MS") else {
        return Ok(None);
    };
    value
        .to_str()
        .and_then(|value| value.parse::<std::num::NonZeroU64>().ok())
        .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms.get())))
        .map(Some)
        .ok_or_else(|| {
            Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "invalid fixture admission timeout",
            ))
        })
}

/// The same planner handles ordinary runs and jobs. A job carries its frozen wait identity.
#[derive(Clone, Copy)]
pub(super) enum WaitFor<'a> {
    Run(
        Wait,
        Option<&'a crate::launch::Interrupt>,
        crate::model::Class,
    ),
    Job {
        job: &'a Job,
        deadline: Instant,
        interrupt: Option<&'a crate::launch::Interrupt>,
    },
}

impl<'a> WaitFor<'a> {
    pub(super) fn mode(self) -> Wait {
        match self {
            Self::Run(wait, ..) => wait,
            Self::Job { deadline, .. } => Wait::Until(deadline),
        }
    }

    pub(super) fn check(self, run: &RunId) -> fastgate_diag::Result<()> {
        let interrupt = match self {
            Self::Run(_, interrupt, _) | Self::Job { interrupt, .. } => interrupt,
        };
        if interrupt.is_some_and(crate::launch::Interrupt::requested) {
            return Err(super::cancelled(run));
        }
        self.mode().check(run, self.deadline_code())
    }

    pub(super) fn deadline_code(self) -> &'static fastgate_diag::Code {
        if matches!(self, Self::Run(_, _, crate::model::Class::Speculative)) {
            &code::ADMISSION_EXPIRED
        } else {
            &code::COMMAND_NOT_RUN
        }
    }

    pub(super) fn admission(self, store: &Store, run: &RunId) -> fastgate_diag::Result<Admission> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verified_admission_deadline_has_a_distinct_code() {
        let run = RunId::new("expired").unwrap();
        let waiting = WaitFor::Run(
            Wait::Until(Instant::now()),
            None,
            crate::model::Class::Speculative,
        );
        let fault = waiting.check(&run).unwrap_err();
        assert_eq!(fault.code.id, code::ADMISSION_EXPIRED.id);
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("the admission deadline expired"));
    }
}
