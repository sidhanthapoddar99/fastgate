//! Admission mode and the deadline shared by a job's wait and launch.

use crate::jobs::lifecycle::Job;
use crate::model::RunId;
use crate::request::Wait;
use crate::store::{Admission, Store};
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::time::{Duration, Instant};

impl Wait {
    pub(super) fn for_fixture(self) -> fastgate_diag::Result<Self> {
        if self == Self::No {
            return Ok(self);
        }
        Ok(match fixture_cutoff()? {
            Some(cutoff) => Self::Until(self.deadline().map_or(cutoff, |at| at.min(cutoff))),
            None => self,
        })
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
        &'static fastgate_diag::Code,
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
        match self {
            Self::Run(_, _, error) => error,
            Self::Job { .. } => &code::COMMAND_NOT_RUN,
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
        let waiting = WaitFor::Run(Wait::Until(Instant::now()), None, &code::ADMISSION_EXPIRED);
        let fault = waiting.check(&run).unwrap_err();
        assert_eq!(fault.code.id, code::ADMISSION_EXPIRED.id);
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("the admission deadline expired"));
    }
}
