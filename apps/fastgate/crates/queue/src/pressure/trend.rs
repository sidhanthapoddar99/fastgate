use serde::{Deserialize, Serialize};

pub(super) const PERIOD_MS: u64 = 250;
const MIN_SPAN_MS: u64 = PERIOD_MS / 2;
const MAX_GAP_MS: u64 = 2 * PERIOD_MS;
const MAX_AGE_MS: u64 = 3 * PERIOD_MS;
const DROP_BYTES: u64 = 16 << 20;
const FULL_PERCENT: u64 = 2;
const CLEAR_SAMPLES: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stall {
    pub span_ms: u64,
    pub some_usec: u64,
    pub full_usec: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Reading {
    pub tick_ms: u64,
    pub available: Option<u64>,
    pub totals: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// The host trend is clear or no uninterrupted observation is available.
    #[default]
    Clear,
    Warning,
    Holding,
    Recovering,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum TrendState {
    #[default]
    Clear,
    Warning,
    Holding,
    Recovering(u8),
}

impl TrendState {
    fn observe(self, warning: bool) -> Self {
        match (self, warning) {
            (Self::Clear, true) => Self::Warning,
            (_, true) => Self::Holding,
            (Self::Holding, false) => Self::Recovering(1),
            (Self::Recovering(n), false) if n < CLEAR_SAMPLES - 1 => Self::Recovering(n + 1),
            (_, false) => Self::Clear,
        }
    }
}

#[derive(Default)]
pub(super) struct Trend {
    prior: Option<Reading>,
    state: TrendState,
}

impl Trend {
    pub(super) fn seed(boot: &str, now: u64, previous: Option<&Signal>) -> Self {
        let Some(previous) = previous.filter(|signal| signal.fresh(boot, now, MAX_GAP_MS - 1))
        else {
            return Self::default();
        };
        Self {
            prior: Some(previous.reading),
            state: previous.state,
        }
    }

    pub(super) fn signal(&self, boot: &str) -> Option<Signal> {
        Some(Signal {
            boot: boot.into(),
            reading: self.prior?,
            state: self.state,
        })
    }

    pub(super) fn sample(&mut self, next: Reading) -> (Option<Stall>, Phase) {
        if self
            .prior
            .and_then(|prior| next.tick_ms.checked_sub(prior.tick_ms))
            .is_some_and(|span| span < MIN_SPAN_MS)
        {
            // A successor can wake early. Keep the old baseline for the next full interval.
            return (None, self.phase());
        }
        let prior = self.prior.replace(next);
        let stall = prior.and_then(|p| delta(p, next));
        self.state = match (stall, prior.and_then(|p| p.available), next.available) {
            (Some(s), Some(before), Some(after)) => self.state.observe(
                before.saturating_sub(after) >= DROP_BYTES
                    && s.full_usec >= s.span_ms * 10 * FULL_PERCENT,
            ),
            _ => TrendState::Clear,
        };
        (stall, self.phase())
    }

    fn phase(&self) -> Phase {
        match self.state {
            TrendState::Clear => Phase::Clear,
            TrendState::Warning => Phase::Warning,
            TrendState::Holding => Phase::Holding,
            TrendState::Recovering(_) => Phase::Recovering,
        }
    }
}

fn delta(prior: Reading, next: Reading) -> Option<Stall> {
    let span_ms = next.tick_ms.checked_sub(prior.tick_ms)?;
    if !(MIN_SPAN_MS..=MAX_GAP_MS).contains(&span_ms) {
        return None;
    }
    let (before_some, before_full) = prior.totals?;
    let (after_some, after_full) = next.totals?;
    Some(Stall {
        span_ms,
        some_usec: after_some.checked_sub(before_some)?,
        full_usec: after_full.checked_sub(before_full)?,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Signal {
    pub boot: String,
    pub reading: Reading,
    state: TrendState,
}

impl Signal {
    #[cfg(test)]
    pub(super) fn fixture(boot: &str, reading: Reading, phase: Phase) -> Self {
        let state = match phase {
            Phase::Clear => TrendState::Clear,
            Phase::Warning => TrendState::Warning,
            Phase::Holding => TrendState::Holding,
            Phase::Recovering => TrendState::Recovering(1),
        };
        Self {
            boot: boot.into(),
            reading,
            state,
        }
    }

    fn fresh(&self, boot: &str, now: u64, max_age: u64) -> bool {
        self.boot == boot
            && now
                .checked_sub(self.reading.tick_ms)
                .is_some_and(|age| age <= max_age)
    }

    pub(super) fn hold(&self, boot: &str, now: u64, available: u64, reserve: u64) -> bool {
        self.fresh(boot, now, MAX_AGE_MS)
            && matches!(self.state, TrendState::Holding | TrendState::Recovering(_))
            && self
                .reading
                .available
                .is_some_and(|n| near_reserve(n, reserve))
            && near_reserve(available, reserve)
    }
}

pub(super) fn near_reserve(available: u64, reserve: u64) -> bool {
    available <= reserve.saturating_add((reserve / 8).min(512 << 20))
}

#[cfg(test)]
mod tests;
