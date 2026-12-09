//! Admission deadline and foreground interruption.

use crate::request::Wait;
use crate::store::{Admission, Store};
use fastgate_base::RunId;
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

#[derive(Clone, Copy)]
pub(super) struct WaitFor<'a>(
    pub(super) Wait,
    pub(super) Option<&'a crate::launch::Interrupt>,
    pub(super) &'static fastgate_diag::Code,
);

impl WaitFor<'_> {
    pub(super) fn mode(self) -> Wait {
        self.0
    }

    pub(super) fn check(self, run: &RunId) -> fastgate_diag::Result<()> {
        if self.1.is_some_and(crate::launch::Interrupt::requested) {
            return Err(super::cancelled(run));
        }
        self.mode().check(run, self.deadline_code())
    }

    pub(super) fn deadline_code(self) -> &'static fastgate_diag::Code {
        self.2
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verified_admission_deadline_has_a_distinct_code() {
        let run = RunId::new("expired").unwrap();
        let waiting = WaitFor(Wait::Until(Instant::now()), None, &code::ADMISSION_EXPIRED);
        let fault = waiting.check(&run).unwrap_err();
        assert_eq!(fault.code.id, code::ADMISSION_EXPIRED.id);
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("the admission deadline expired"));
    }
}
