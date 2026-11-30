use std::time::{Duration, Instant};

/// Absolute CLOCK_MONOTONIC time on this boot. Launchers can carry it unchanged across exec.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MonotonicDeadline(Duration);

impl MonotonicDeadline {
    pub(crate) fn after(budget: Duration) -> Option<Self> {
        monotonic_now().checked_add(budget).map(Self)
    }

    pub(crate) const fn from_stamp(stamp: Duration) -> Self {
        Self(stamp)
    }

    pub(crate) const fn stamp(self) -> Duration {
        self.0
    }

    pub(crate) fn remaining(self) -> Duration {
        self.0.saturating_sub(monotonic_now())
    }

    pub(crate) fn expired(self) -> bool {
        monotonic_now() >= self.0
    }

    /// For callers that only accept Instant. Sample the remaining time first so a pause can only
    /// increase this advisory budget. Never use this approximation to authorize a lane.
    pub(crate) fn advisory(self, between_clocks: impl FnOnce()) -> Option<Instant> {
        let left = self.remaining();
        between_clocks();
        Instant::now().checked_add(left)
    }
}

pub(crate) fn monotonic_now() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

#[derive(Clone, Copy)]
pub(crate) enum Deadline {
    Local(Instant),
    Monotonic(MonotonicDeadline),
}

impl Deadline {
    pub(crate) fn remaining(self) -> Duration {
        match self {
            Self::Local(end) => end.saturating_duration_since(Instant::now()),
            Self::Monotonic(end) => end.remaining(),
        }
    }
}
