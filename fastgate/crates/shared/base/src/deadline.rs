use serde::{Deserialize, Serialize};
use std::{
    io,
    time::{Duration, Instant},
};

/// Absolute monotonic time on this boot. Launchers can carry it unchanged across exec.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct MonotonicDeadline(Duration);

impl MonotonicDeadline {
    pub fn after(budget: Duration) -> Option<Self> {
        monotonic_now()?.checked_add(budget).map(Self)
    }

    /// Sample the kernel clock first so preemption during conversion can only shorten the cutoff.
    pub fn from_instant(end: Instant) -> Option<Self> {
        let now = monotonic_now()?;
        now.checked_add(end.saturating_duration_since(Instant::now()))
            .map(Self)
    }

    pub fn time_left(self) -> io::Result<Duration> {
        let left = self.remaining();
        if left.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(left)
        }
    }

    pub const fn from_stamp(stamp: Duration) -> Self {
        Self(stamp)
    }

    pub const fn stamp(self) -> Duration {
        self.0
    }

    pub fn remaining(self) -> Duration {
        monotonic_now().map_or(Duration::ZERO, |now| self.0.saturating_sub(now))
    }

    pub fn expired(self) -> bool {
        monotonic_now().is_none_or(|now| now >= self.0)
    }

    /// A local timer for interfaces that still take Instant, preserving elapsed cutoffs.
    pub fn instant(self) -> Option<Instant> {
        let now = Instant::now();
        let tick = monotonic_now()?;
        if let Some(remaining) = self.0.checked_sub(tick) {
            now.checked_add(remaining)
        } else {
            now.checked_sub(tick - self.0)
        }
    }

    /// For callers that only accept Instant. Sample the remaining time first so a pause can only
    /// increase this advisory budget. Never use this approximation to authorize a lane.
    pub fn advisory(self, between_clocks: impl FnOnce()) -> Option<Instant> {
        let left = self.remaining();
        between_clocks();
        Instant::now().checked_add(left)
    }
}

#[cfg(unix)]
pub fn monotonic_now() -> Option<Duration> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Some(Duration::new(now.tv_sec as u64, now.tv_nsec as u32))
}

#[cfg(windows)]
pub fn monotonic_now() -> Option<Duration> {
    use std::sync::OnceLock;
    static FREQUENCY: OnceLock<Option<u64>> = OnceLock::new();
    let frequency = (*FREQUENCY.get_or_init(|| {
        let value = u64::try_from(winsafe::QueryPerformanceFrequency().ok()?).ok()?;
        (value > 0).then_some(value)
    }))?;
    let ticks = u64::try_from(winsafe::QueryPerformanceCounter().ok()?).ok()?;
    let secs = ticks / frequency;
    let fraction = u128::from(ticks % frequency) * 1_000_000_000;
    let nanos = u32::try_from(fraction / u128::from(frequency)).ok()?;
    Some(Duration::new(secs, nanos))
}
