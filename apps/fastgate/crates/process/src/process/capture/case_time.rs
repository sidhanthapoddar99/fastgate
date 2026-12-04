//! Account for optional startup separately from the hard target and original case deadline.

use super::CaseTrace;
use std::{
    io,
    time::{Duration, Instant},
};

const RECORDER_STARTUP: Duration = Duration::from_secs(1);

/// The original scheduler deadline for this case and the enclosing verdict deadline.
#[derive(Clone, Copy)]
pub struct CaseDeadline {
    plain: Instant,
    target: Instant,
    recording_cap: Duration,
}

impl CaseDeadline {
    pub fn new(plain: Instant, target: Instant) -> Self {
        Self {
            plain: plain.min(target),
            target,
            recording_cap: RECORDER_STARTUP,
        }
    }

    /// Apply an ordinary target deadline and this attempt's reserved optional setup time.
    pub fn with_optional_window(
        mut self,
        ordinary: Instant,
        setup: Duration,
        reserved: Duration,
    ) -> Self {
        self.plain = self.plain.min(ordinary);
        self.recording_cap = self.recording_cap.min(setup);
        if let Some(hard) = self.plain.checked_add(reserved) {
            self.target = self.target.min(hard);
        }
        self
    }

    pub fn plain(self) -> Instant {
        self.plain
    }

    pub(super) fn start_recording(self, started: Instant) -> Option<Startup> {
        if self.recording_cap.is_zero()
            || started >= self.plain
            || self.plain.checked_add(self.recording_cap)? > self.target
        {
            return None;
        }
        Some(Startup {
            case: self,
            started,
            until: started.checked_add(self.recording_cap)?,
        })
    }
}

pub(super) enum Timing {
    Plain(Instant),
    Recording(Startup, Option<CaseTrace>),
}

impl Timing {
    pub(super) fn original(&self) -> Instant {
        match self {
            Self::Plain(deadline) => *deadline,
            Self::Recording(startup, _) => startup.case.plain,
        }
    }

    pub(super) fn latest(&self) -> Instant {
        match self {
            Self::Plain(deadline) => *deadline,
            Self::Recording(startup, _) => startup.case.target,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Startup {
    case: CaseDeadline,
    started: Instant,
    pub(super) until: Instant,
}

impl Startup {
    pub(super) fn attachment_deadline(self, now: Instant) -> Instant {
        let share = self.case.plain.saturating_duration_since(self.started) / 4;
        now.checked_add(share)
            .map_or(self.until, |end| end.min(self.until))
    }

    /// Called before sending the first byte allowing user code to run, or before the plain
    /// helper is started after a verified untouched attempt.
    pub(super) fn finish(self, now: Instant) -> io::Result<CaseClock> {
        let deadline = now
            .checked_duration_since(self.started)
            .and_then(|elapsed| self.case.plain.checked_add(elapsed))
            .filter(|deadline| *deadline <= self.case.target)
            .ok_or_else(|| {
                io::Error::other("the case cannot fit after optional recorder startup")
            })?;
        Ok(CaseClock {
            started: now,
            deadline,
        })
    }
}

pub(super) struct CaseClock {
    pub(super) started: Instant,
    pub(super) deadline: Instant,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_setup_preserves_the_plain_case_window_before_launch_and_fallback() {
        let start = Instant::now();
        let case = CaseDeadline::new(
            start + Duration::from_millis(100),
            start + Duration::from_secs(2),
        );
        let optional_started = start + Duration::from_millis(10);
        let startup = case.start_recording(optional_started).unwrap();
        let ready = optional_started + Duration::from_millis(65);
        let untouched = optional_started + Duration::from_millis(120);
        for after in [ready, untouched] {
            let clock = startup.finish(after).unwrap();
            let earned_runtime = Duration::from_millis(85);
            assert_eq!(clock.started, after);
            assert!(after + earned_runtime > case.plain());
            assert!(after + earned_runtime < clock.deadline);
            assert_eq!(
                clock.deadline - clock.started,
                case.plain() - optional_started
            );
        }
    }

    #[test]
    fn recording_cannot_use_time_reserved_for_the_plain_case_or_extend_the_target() {
        let start = Instant::now();
        let plain = start + Duration::from_millis(100);
        assert!(
            CaseDeadline::new(plain, plain + Duration::from_millis(900))
                .start_recording(start)
                .is_none()
        );
        let hard = plain + Duration::from_secs(1);
        let startup = CaseDeadline::new(plain, hard)
            .start_recording(start)
            .unwrap();
        assert_eq!(
            startup
                .finish(start + Duration::from_secs(1))
                .unwrap()
                .deadline,
            hard
        );
        assert!(startup.finish(hard).is_err());
    }

    #[test]
    fn attachment_uses_the_remaining_startup_allowance() {
        let start = Instant::now();
        let hard = start + Duration::from_secs(30);
        let short = CaseDeadline::new(start + Duration::from_millis(200), hard)
            .start_recording(start)
            .unwrap();
        assert_eq!(
            short.attachment_deadline(start),
            start + Duration::from_millis(50)
        );
        let long = CaseDeadline::new(start + Duration::from_secs(20), hard)
            .start_recording(start)
            .unwrap();
        assert_eq!(
            long.attachment_deadline(start + Duration::from_millis(100)),
            long.until
        );
    }
}
