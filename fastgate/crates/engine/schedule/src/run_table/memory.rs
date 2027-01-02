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
    /// Cases a previous whole run held together, and its peak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proven: Option<(u32, u64)>,
    /// At most one more than was actually running, even after a burst of exits.
    limit: u32,
}

impl Table {
    /// A failed read revokes the last credit immediately.
    pub fn forget_sample(&mut self) {
        self.sample = None;
    }

    /// A fully funded wave has nothing to gain from measuring memory.
    /// Keep watching a measured wave until its cases have drained.
    pub fn needs_sample(&self) -> bool {
        !self.cases.is_empty()
            && (self.sample.is_some()
                || self.waiting.values().any(|(_, next, each)| {
                    matches!(next, Next::Case { failed: false, .. })
                        && self.allowance.width(self.slots, *each) < self.slots
                }))
    }

    /// Only count a wave of ordinary cases using their own slots and memory.
    pub fn measured_cases(&self) -> Option<u32> {
        let held = self.held(true);
        (held.bytes > self.allowance.memory
            && self.lent == 0
            && held.slots <= self.slots
            && self.ordinary(held))
        .then_some(held.slots)
    }

    fn ordinary(&self, held: Room) -> bool {
        self.turn.is_none()
            && self.suites.is_empty()
            && held.jobs == 0
            && held.again == 0
            && self.retries == 0
    }

    #[cfg(test)]
    pub(super) fn sample(&mut self, used: u64, until: u64) -> Option<u32> {
        self.observe(used, until, None)
    }

    /// The previous wave can fill slots from the first fresh reading.
    /// It never pays for another CPU, nor overrides a high reading.
    pub fn observe(&mut self, used: u64, until: u64, proven: Option<(u32, u64)>) -> Option<u32> {
        if self.cases.is_empty() && self.growing().is_none() && proven.is_none() {
            self.forget_sample();
            return None;
        }
        let held = self.held(true);
        let completed = self.sample.is_some_and(|s| s.completed);
        let limit = if self.ordinary(held) {
            held.slots.saturating_add(1)
        } else {
            0
        };
        self.sample = Some(Sample {
            until,
            completed,
            used,
            proven,
            limit,
        });
        self.sampled_width()
    }

    /// Only a backlog still present when the queue asks can take the new CPU.
    pub fn sampled_width(&self) -> Option<u32> {
        let sample = self.sample?;
        if let Some(demand) = self.compiler_demand() {
            let width = demand.fits(self.allowance.memory);
            return (width > self.slots && width > self.jobs()?).then_some(width);
        }
        let limit = sample.limit;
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
        if !self.ordinary(held) || !matches!(next, Next::Case { failed: false, .. }) {
            return None;
        }
        // A larger ordinary grant can arrive after the reading. Do not
        // ration cases that fit in full, but still respect memory pressure.
        let funded = self.allowance.memory.saturating_sub(held.bytes) >= each;
        let proven = sample.proven.is_some_and(|(width, peak)| {
            held.slots < width.min(self.slots)
                && self.allowance.memory.saturating_sub(peak) >= each.saturating_add(peak / 4)
        });
        if !funded && !proven && !sample.completed {
            return None;
        }
        Some((funded || proven || held.slots < sample.limit) && left - each >= sample.used / 4)
    }
}

/// Work a run can actually start, and the runner memory it needs in all.
/// The present grant never goes down. Zero asks for no additional memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demand {
    pub threads: u32,
    pub runner: u64,
    /// Additional memory per compiler. Cases are priced as one wave.
    pub each: u64,
}

impl Demand {
    /// How many of these threads fit without using service memory.
    pub fn fits(&self, memory: u64) -> u32 {
        let Some(free) = memory.checked_sub(self.runner) else {
            return 0;
        };
        let jobs = free.checked_div(self.each).unwrap_or(u64::MAX);
        self.threads.min(u32::try_from(jobs).unwrap_or(u32::MAX))
    }

    pub fn bytes(&self, threads: u32) -> u64 {
        self.runner
            .saturating_add(self.each.saturating_mul(threads.into()))
    }

    pub fn funded(threads: u32) -> Self {
        Self {
            threads,
            runner: 0,
            each: 0,
        }
    }
}

impl Table {
    /// Reserve every compiler job and any other work in full, including
    /// a case beside the build. Extra observed use also keeps its margin.
    fn compiler_demand(&self) -> Option<Demand> {
        let (room, jobs) = self.growing()?;
        let used = self.sample.map_or(0, |s| s.used);
        let base = used.saturating_add(used / 4).saturating_sub(room.bytes);
        let other = self.held(true).bytes.saturating_sub(room.bytes);
        Some(Demand {
            threads: jobs.width,
            each: jobs.each,
            runner: base.max(other.max(self.allowance.charge(jobs.beside))),
        })
    }

    /// Use room already paid for first. Once it is full, ask for a whole
    /// new case and the same margin on live use as the launch decision.
    pub fn demand(&self) -> Option<Demand> {
        if let Some(compiler) = self.compiler_demand() {
            return Some(compiler);
        }
        if let Some(width) = self.sampled_width() {
            return Some(Demand::funded(width));
        }
        let sample = self.sample?;
        let held = self.held(true);
        if !self.ordinary(held) || self.keeper().is_some() || self.cases.is_empty() {
            return None;
        }
        let each = self
            .waiting
            .values()
            .filter_map(|(_, next, each)| {
                matches!(next, Next::Case { failed: false, .. }).then_some(*each)
            })
            .max();
        let busy = Demand::funded(self.slots);
        let Some(each) = each else { return Some(busy) };
        if held.slots != self.slots || self.lent > 0 {
            return Some(busy);
        }
        let measured = sample.used.saturating_add(sample.used / 4);
        // Before a case has completed it can still grow to its full charge.
        let base = if sample.completed {
            measured
        } else {
            measured.max(held.bytes)
        };
        Some(Demand {
            threads: self.slots.saturating_add(1),
            runner: base.saturating_add(each),
            each: 0,
        })
    }
}
