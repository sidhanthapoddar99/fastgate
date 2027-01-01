//! What a recent look at the runner lets its ordinary cases share.
//! Keep the original charges on the rows. A compiler, a suite and a loan
//! must never spend the difference, even when cases finish out of order.

use super::{Next, Room, Table};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(super) struct Sample {
    pub(super) until: u64,
    /// One launch of the first wave finished. A look at startup alone proves little.
    pub(super) completed: bool,
    used: u64,
    /// At most one more than was actually running, even after a burst of exits.
    limit: u32,
}

impl Table {
    /// A failed read revokes the last credit immediately.
    pub fn forget_sample(&mut self) {
        self.sample = None;
    }

    /// Record a slice reading. Return the width worth asking the queue for, if any.
    pub fn sample(&mut self, used: u64, until: u64) -> Option<u32> {
        if self.cases.is_empty() {
            self.forget_sample();
            return None;
        }
        let held = self.held(true);
        let completed = self.sample.is_some_and(|s| s.completed);
        let limit = held.slots.saturating_add(1);
        self.sample = Some(Sample {
            until,
            completed,
            used,
            limit,
        });
        self.sampled_width()
    }

    /// Only a backlog still present when the queue asks can take the new CPU.
    pub fn sampled_width(&self) -> Option<u32> {
        let limit = self.sample?.limit;
        if limit <= self.slots || self.waiting.is_empty() || self.keeper().is_some() {
            return None;
        }
        let held = self.held(true);
        let each = self
            .waiting
            .values()
            .filter(|(_, next, each)| self.measured(held, *next, *each) == Some(true))
            .map(|(_, _, each)| *each)
            .max()?;
        // All current charges stay in the table. Offer as many whole new
        // cases as fit. Only one additional slot may depend on measured use.
        let whole = self.allowance.memory.checked_div(each)?;
        let after = self
            .allowance
            .memory
            .saturating_sub(held.bytes)
            .checked_div(each)?;
        let funded = whole.min(u64::from(held.slots).saturating_add(after));
        Some(
            u32::try_from(funded)
                .unwrap_or(u32::MAX)
                .max(self.slots + 1),
        )
    }

    /// None keeps the ordinary accounting. Always leave room for a whole new
    /// case and a quarter of the current use for growth after the reading.
    pub(super) fn measured(&self, held: Room, next: Next, each: u64) -> Option<bool> {
        let sample = self.sample?;
        if held.slots == 0 || !matches!(next, Next::Case { .. }) {
            return None;
        }
        let left = self.allowance.memory.saturating_sub(sample.used);
        if left < each {
            return Some(false);
        }
        if self.turn.is_some()
            || !self.suites.is_empty()
            || held.jobs > 0
            || held.again > 0
            || self.retries > 0
            || !matches!(next, Next::Case { failed: false, .. })
        {
            return None;
        }
        // A larger ordinary grant can arrive after the reading. Do not
        // ration cases that fit in full, but still respect memory pressure.
        let funded = self.allowance.memory.saturating_sub(held.bytes) >= each;
        if !funded && !sample.completed {
            return None;
        }
        Some((funded || held.slots < sample.limit) && left - each >= sample.used / 4)
    }
}
