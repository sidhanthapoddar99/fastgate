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

impl Sample {
    /// Before the first completion a low reading can mean that the
    /// cases are still allocating. Leave the usual quarter on the larger
    /// of their full charges and the measured runner, including its tools.
    fn with_margin(self, charged: u64) -> u64 {
        let base = if self.completed {
            self.used
        } else {
            self.used.max(charged)
        };
        base.saturating_add(base / 4)
    }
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
                || self.waiting.values().any(|wait| {
                    matches!(wait.next, Next::Case { failed: false, .. })
                        && self.allowance.width(self.slots, wait.each) < self.slots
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
        // A previous stage can already have every thread. Wake the queue
        // when the cases cannot fill them on the memory that came with it.
        if held.slots < self.slots
            && self.ordinary(held)
            && !self.waiting.is_empty()
            && self
                .case_demand(held)
                .is_some_and(|need| need.short(self.slots, self.allowance.memory))
        {
            return Some(self.slots);
        }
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
            .filter(|wait| self.measured(held, wait.next, wait.each) == Some(true))
            .map(|wait| wait.each)
            .max()?;
        // All current charges stay in the table. Offer as many whole new
        // cases as fit. Only one additional slot may depend on measured use.
        let whole = self.allowance.memory.checked_div(each)?;
        let committed = held.bytes.max(sample.with_margin(held.bytes));
        let after = self
            .allowance
            .memory
            .saturating_sub(committed)
            .checked_div(each)?;
        if after == 0 && !sample.completed && sample.proven.is_none() {
            return None;
        }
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
    /// Cases already running, covered by `runner` even when a loan helped them start.
    pub active: u32,
    /// Additional memory per new case or compiler.
    pub each: u64,
}

impl Demand {
    /// How many of these threads fit without using service memory.
    pub fn fits(&self, memory: u64) -> u32 {
        let Some(free) = memory.checked_sub(self.runner) else {
            return 0;
        };
        let jobs = free.checked_div(self.each).unwrap_or(u64::MAX);
        self.threads.min(
            self.active
                .saturating_add(u32::try_from(jobs).unwrap_or(u32::MAX)),
        )
    }

    /// Can a larger limit let another job use one of these threads?
    pub fn short(&self, threads: u32, memory: u64) -> bool {
        threads.min(self.threads) > self.active.max(self.fits(memory))
    }

    pub fn bytes(&self, threads: u32) -> u64 {
        let extra = threads.saturating_sub(self.active);
        self.runner
            .saturating_add(self.each.saturating_mul(extra.into()))
    }

    pub fn funded(threads: u32) -> Self {
        Self {
            threads,
            runner: 0,
            active: 0,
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
            active: 0,
            each: jobs.each,
            runner: base.max(other.max(self.allowance.charge(jobs.beside))),
        })
    }

    /// A single target can have a whole queue of cases behind its first
    /// request. Count them once, without changing its place in line.
    pub fn demand(&self) -> Option<Demand> {
        if let Some(compiler) = self.compiler_demand() {
            return Some(compiler);
        }
        let held = self.held(true);
        if !self.ordinary(held) || self.cases.is_empty() {
            return None;
        }
        self.case_demand(held)
    }

    fn case_demand(&self, held: Room) -> Option<Demand> {
        let sample = self.sample?;
        if self.keeper().is_some() {
            return None;
        }
        let (ready, each) = self
            .waiting
            .values()
            .filter(|wait| matches!(wait.next, Next::Case { failed: false, .. }))
            .fold((0u32, 0u64), |(count, price), wait| {
                (count.saturating_add(wait.ready), price.max(wait.each))
            });
        if ready == 0 {
            return Some(Demand::funded(self.slots));
        }
        let active = held.slots;
        let total = active.saturating_add(ready);
        let measured = sample.used.saturating_add(sample.used / 4);
        // With headroom for a light case, fill paid slots and allow at most
        // one more on measured use. No need to promise a whole cold wave.
        if measured < held.bytes {
            if let Some(width) = self.sampled_width() {
                return Some(Demand::funded(width.min(total)));
            }
            if sample.completed && measured.saturating_add(each) <= self.allowance.memory {
                return Some(Demand::funded(self.slots));
            }
        }
        // A heavy wave gets the full cost of every ready launch. Only one
        // new launch may rely on an earlier case using less than its charge.
        let light = measured < held.bytes;
        Some(Demand {
            active,
            threads: if light {
                active.saturating_add(1)
            } else {
                total
            },
            runner: sample.with_margin(held.bytes),
            each,
        })
    }
}
