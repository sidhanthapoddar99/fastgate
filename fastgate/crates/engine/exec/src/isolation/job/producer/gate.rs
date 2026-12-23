//! The order a producer started suspended in its Job is let run in: it is recorded as placed, then
//! the queue's last check runs, and only that check's own release resumes it. A refused check, a
//! stop or a passed deadline discards it before its first instruction. The order is a plain
//! function over [`Suspended`], so it is tested where no Job exists.

use crate::process::owned::{self, WorkPhase};
use crate::producer::Check;
use fastgate_diag::Diagnostic;
use std::io;
use std::time::Instant;

/// A producer created suspended inside its unit.
pub(crate) trait Suspended {
    fn pid(&self) -> u32;
    /// Lets it run its first instruction.
    fn resume(&mut self) -> io::Result<()>;
    /// Ends it before it ran anything.
    fn discard(&mut self);
}

/// Records `held` as placed, runs the Handoff check, and resumes it only from inside that check's
/// release. On any refusal it is discarded, so no instruction of it ran.
pub(crate) fn open(
    held: &mut dyn Suspended,
    deadline: Option<Instant>,
    check: Option<&Check<'_>>,
    placed: &mut dyn FnMut(u32) -> io::Result<()>,
    fault: &dyn Fn(&io::Error) -> Box<Diagnostic>,
) -> fastgate_diag::Result<()> {
    let pid = held.pid();
    let opened = placed(pid).map_err(|e| fault(&e)).and_then(|()| {
        allowed(deadline).map_err(|e| fault(&e))?;
        let mut release = || -> fastgate_diag::Result<()> {
            allowed(deadline).map_err(|e| fault(&e))?;
            held.resume().map_err(|e| fault(&e))
        };
        match check {
            Some(check) => check(WorkPhase::Handoff, deadline, &mut release),
            None => release(),
        }
    });
    if opened.is_err() {
        held.discard();
    }
    opened
}

/// Whether work may still start: no stop or unproved retirement has closed launches, and the
/// deadline has not passed.
pub(crate) fn allowed(deadline: Option<Instant>) -> io::Result<()> {
    if owned::launches_blocked() || owned::stopping() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if deadline.is_some_and(|at| Instant::now() >= at) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes;
    use std::sync::{Arc, Mutex};

    struct Fake {
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Suspended for Fake {
        fn pid(&self) -> u32 {
            7
        }
        fn resume(&mut self) -> io::Result<()> {
            self.log.lock().unwrap().push("resume");
            Ok(())
        }
        fn discard(&mut self) {
            self.log.lock().unwrap().push("discard");
        }
    }

    fn fault(e: &io::Error) -> Box<Diagnostic> {
        Diagnostic::error(&codes::run::CANNOT_START, e.to_string()).boxed()
    }

    fn run(refuse: bool) -> (fastgate_diag::Result<()>, Vec<&'static str>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut held = Fake { log: log.clone() };
        let seen = log.clone();
        let check = move |phase: WorkPhase,
                          _: Option<Instant>,
                          release: &mut dyn FnMut() -> fastgate_diag::Result<()>|
              -> fastgate_diag::Result<()> {
            seen.lock().unwrap().push(match phase {
                WorkPhase::Preflight => "preflight",
                WorkPhase::Handoff => "handoff",
                WorkPhase::Case => "case",
            });
            if refuse {
                return Err(Diagnostic::error(&codes::queue::FLOOR_BROKEN, "refused").boxed());
            }
            release()?;
            seen.lock().unwrap().push("released");
            Ok(())
        };
        let placed_log = log.clone();
        let out = open(
            &mut held,
            None,
            Some(&check),
            &mut |pid| {
                assert_eq!(pid, 7);
                placed_log.lock().unwrap().push("placed");
                Ok(())
            },
            &fault,
        );
        let calls = log.lock().unwrap().clone();
        (out, calls)
    }

    #[test]
    fn a_suspended_producer_resumes_only_inside_the_handoff_release() {
        let (out, calls) = run(false);
        assert!(out.is_ok());
        assert_eq!(calls, ["placed", "handoff", "resume", "released"]);
    }

    #[test]
    fn a_refused_handoff_never_resumes_the_producer_and_discards_it() {
        let (out, calls) = run(true);
        assert!(out.is_err());
        assert_eq!(calls, ["placed", "handoff", "discard"]);
    }

    #[test]
    fn a_failed_placement_discards_before_any_check() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut held = Fake { log: log.clone() };
        let out = open(
            &mut held,
            None,
            None,
            &mut |_| Err(io::Error::other("not placed")),
            &fault,
        );
        assert!(out.is_err());
        assert_eq!(*log.lock().unwrap(), ["discard"]);
    }

    #[test]
    fn a_passed_deadline_discards_before_the_release() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut held = Fake { log: log.clone() };
        let past = Instant::now() - std::time::Duration::from_secs(1);
        let out = open(&mut held, Some(past), None, &mut |_| Ok(()), &fault);
        assert!(out.is_err());
        assert_eq!(*log.lock().unwrap(), ["discard"]);
    }
}
