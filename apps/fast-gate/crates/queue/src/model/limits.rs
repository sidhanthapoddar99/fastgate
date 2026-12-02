//! The limits `[reserve]` in the global config sets, and the budget they leave on one machine.

use super::record::Kept;
use crate::machine::Machine;
use fast_gate_config::amount::{self, Amount, Unit};
use fast_gate_config::global::Reserve;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// `[reserve]`, parsed. The config loader has already checked every form, so a parse failure
/// here means a caller built a `Reserve` by hand, and it is an error, never a default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub reserve_cpu: Amount,
    pub reserve_memory: Option<Amount>,
    pub memory_floor: Amount,
    pub disk_floor: Amount,
    pub sweep_all_incremental: bool,
    /// A percentage of fast-gate's budget.
    pub edit_lane: u8,
    pub starve_after: Duration,
}

impl Limits {
    pub fn from_config(r: &Reserve) -> fast_gate_diag::Result<Self> {
        let parse = |text: &str, unit, key: &str| {
            amount::parse(text, unit).map_err(|why| bad(key, text, &why))
        };
        let lane = match parse(&r.edit_lane.value, Unit::Percent, "reserve.edit-lane")? {
            Amount::Percent(p) => p,
            Amount::Count(_) => return Err(bad("reserve.edit-lane", &r.edit_lane.value, "")),
        };
        let starve = &r.starve_after.value;
        Ok(Self {
            reserve_cpu: parse(&r.cpu.value, Unit::Threads, "reserve.cpu")?,
            reserve_memory: r
                .memory
                .as_ref()
                .map(|setting| parse(&setting.value, Unit::Memory, "reserve.memory"))
                .transpose()?,
            memory_floor: parse(&r.memory_floor.value, Unit::Memory, "reserve.memory-floor")?,
            disk_floor: parse(&r.disk_floor.value, Unit::Memory, "reserve.disk-floor")?,
            sweep_all_incremental: r.sweep_all_incremental.value,
            edit_lane: lane,
            starve_after: fast_gate_config::build::duration::parse(starve)
                .map_err(|why| bad("reserve.starve-after", starve, &why))?,
        })
    }

    pub(crate) fn reserve_bytes(&self, total: u64) -> u64 {
        const DEFAULT_CAP: u64 = 8 << 30;
        self.reserve_memory.map_or_else(
            || {
                Amount::Percent(20)
                    .of(total)
                    .min(DEFAULT_CAP)
                    .max(self.memory_floor.of(total))
            },
            |explicit| explicit.of(total),
        )
    }

    /// The budget these limits leave on `machine`. A reserve that leaves no thread or no memory,
    /// or an edit lane of the whole budget, is an error, because some run would wait forever.
    pub fn budget(&self, machine: &Machine) -> fast_gate_diag::Result<Budget> {
        let threads_total = u64::from(machine.threads);
        let reserve_threads = self.reserve_threads(threads_total);
        let reserve_memory = self.reserve_bytes(machine.memory_total);
        let threads = threads_total - reserve_threads;
        let memory = machine.memory_total.saturating_sub(reserve_memory);
        if threads == 0 || memory == 0 {
            return Err(Box::new(Diagnostic::error(
                &code::NO_BUDGET,
                format!(
                    "the reserve keeps {reserve_threads} of {threads_total} threads and {} of {} \
                     free, which leaves fast-gate nothing",
                    crate::bytes(reserve_memory),
                    crate::bytes(machine.memory_total)
                ),
            )));
        }
        if self.edit_lane >= 100 {
            return Err(Box::new(Diagnostic::error(
                &code::NO_BUDGET,
                "an edit lane of 100% leaves suites nothing: every suite would wait forever",
            )));
        }
        let lane = Amount::Percent(self.edit_lane);
        Ok(Budget {
            threads: threads as u32,
            memory,
            reserve_threads: reserve_threads as u32,
            reserve_memory,
            floor: self.memory_floor.of(machine.memory_total),
            // Suites keep at least one thread, however small the budget.
            lane_threads: lane.of(threads).min(threads - 1) as u32,
            lane_memory: lane.of(memory),
            starve_after_ms: self.starve_after.as_millis() as u64,
        })
    }
}

impl Limits {
    /// The threads the reserve keeps of `total`. A percentage scales with the machine and keeps a
    /// thread for fast-gate on the smallest one; a count is what was asked for, and may leave
    /// nothing.
    fn reserve_threads(&self, total: u64) -> u64 {
        match self.reserve_cpu {
            Amount::Percent(_) => self.reserve_cpu.of(total).min(total.saturating_sub(1)),
            Amount::Count(n) => n.min(total),
        }
    }
}

fn bad(key: &str, text: &str, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::BAD_AMOUNT,
        format!("`{key}`: `{text}` is not valid: {why}"),
    ))
}

/// The resolved local reserve and lane of a waiting caller. Older tickets used the observer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingPolicy {
    pub kept: Kept,
    pub edit_lane: u8,
    pub starve_after_ms: u64,
}

impl WaitingPolicy {
    pub fn budget(&self, machine: &Machine) -> Budget {
        let threads = machine.threads.saturating_sub(self.kept.threads);
        let memory = machine.memory_total.saturating_sub(self.kept.memory);
        let lane = Amount::Percent(self.edit_lane.min(99));
        Budget {
            threads,
            memory,
            reserve_threads: self.kept.threads,
            reserve_memory: self.kept.memory,
            floor: self.kept.floor,
            lane_threads: (lane.of(u64::from(threads)) as u32).min(threads.saturating_sub(1)),
            lane_memory: lane.of(memory),
            starve_after_ms: self.starve_after_ms,
        }
    }
}

/// What fast-gate may use on this machine: everything but the reserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Budget {
    /// Threads fast-gate's runs may hold at once.
    pub threads: u32,
    /// Bytes fast-gate's runs may hold at once.
    pub memory: u64,
    pub reserve_threads: u32,
    pub reserve_memory: u64,
    /// No run starts while available memory is below this.
    pub floor: u64,
    /// The part of the budget only edit-loop runs may use.
    pub lane_threads: u32,
    pub lane_memory: u64,
    /// A run that has waited this long lets nothing new pass it.
    pub starve_after_ms: u64,
}

impl Budget {
    /// What this budget keeps free, as a lease records it.
    pub fn kept(&self) -> Kept {
        Kept {
            threads: self.reserve_threads,
            memory: self.reserve_memory,
            floor: self.floor,
        }
    }

    /// This budget kept to the strictest of its own reserve and `others`: the most threads, memory
    /// and floor any of them keeps free. The edit lane keeps its share of what is left, so suites
    /// keep theirs, and still leaves suites a thread when there is one.
    pub fn strictest<'a>(mut self, others: impl IntoIterator<Item = &'a Kept>) -> Self {
        let (threads, memory) = (self.threads, self.memory);
        for k in others {
            if k.threads > self.reserve_threads {
                self.threads = self
                    .threads
                    .saturating_sub(k.threads - self.reserve_threads);
                self.reserve_threads = k.threads;
            }
            if k.memory > self.reserve_memory {
                self.memory = self.memory.saturating_sub(k.memory - self.reserve_memory);
                self.reserve_memory = k.memory;
            }
            self.floor = self.floor.max(k.floor);
        }
        let lane = scale(
            u64::from(self.lane_threads),
            u64::from(threads),
            u64::from(self.threads),
        );
        // A lane that had a thread keeps one, so an edit run still passes the suites.
        let lane = (lane as u32).max(self.lane_threads.min(1));
        self.lane_threads = lane.min(self.threads.saturating_sub(1));
        self.lane_memory = scale(self.lane_memory, memory, self.memory).min(self.memory);
        self
    }
}

/// `part` of `whole`, as the same share of `now`, rounded down.
fn scale(part: u64, whole: u64, now: u64) -> u64 {
    match whole {
        0 => 0,
        w => (u128::from(part) * u128::from(now) / u128::from(w)) as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strictest_reserve_and_floor_win() {
        let limits = Limits::from_config(&Reserve::default()).expect("defaults parse");
        let own = limits.budget(&machine(32, 100)).expect("budget");
        let strict = Kept {
            threads: 30,
            memory: 90 << 30,
            floor: 8 << 30,
        };
        let lax = Kept {
            threads: 0,
            memory: 0,
            floor: 0,
        };
        let b = own.strictest([&lax, &strict]);
        assert_eq!((b.threads, b.reserve_threads), (2, 30));
        assert_eq!((b.memory, b.reserve_memory), (10 << 30, 90 << 30));
        assert_eq!((b.floor, b.lane_threads), (8 << 30, 1));
        assert!(b.lane_memory <= b.memory);
        assert_eq!(
            own.strictest([&lax]),
            own,
            "a laxer reserve changes nothing"
        );
        assert_eq!(own.strictest([&own.kept()]), own);
    }

    #[test]
    fn a_stricter_reserve_keeps_the_lanes_share_and_leaves_suites_theirs() {
        let limits = Limits {
            reserve_cpu: Amount::Count(0),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(0),
            disk_floor: Amount::Count(0),
            sweep_all_incremental: false,
            edit_lane: 15,
            starve_after: std::time::Duration::from_secs(600),
        };
        let own = limits.budget(&machine(32, 64)).expect("budget");
        let strict = Kept {
            threads: 0,
            memory: 60 << 30,
            floor: 0,
        };
        let b = own.strictest([&strict]);
        assert_eq!(b.memory, 4 << 30);
        assert_eq!(
            b.lane_memory,
            (4u64 << 30) * 15 / 100,
            "15% of what is left"
        );
        assert!(b.memory - b.lane_memory >= 3 << 30, "suites keep 85%");
    }

    fn machine(threads: u32, gib: u64) -> Machine {
        Machine::fixed(threads, gib << 30, gib << 30)
    }

    #[test]
    fn the_defaults_leave_three_quarters_of_the_threads() {
        let limits = Limits::from_config(&Reserve::default()).expect("defaults parse");
        let b = limits.budget(&machine(32, 123)).expect("budget");
        assert_eq!((b.threads, b.reserve_threads), (24, 8));
        assert_eq!(b.lane_threads, 4);
        assert_eq!(b.floor, 3 << 29);
        assert_eq!(b.memory, 115 << 30);
        assert_eq!(b.starve_after_ms, 600_000);
    }

    #[test]
    fn the_defaults_leave_a_small_machine_a_thread_for_suites() {
        let limits = Limits::from_config(&Reserve::default()).expect("defaults parse");
        for threads in [1, 2, 3] {
            let b = limits.budget(&machine(threads, 4)).expect("a budget");
            assert!(b.threads >= 1, "{threads}: {b:?}");
            assert!(
                b.threads - b.lane_threads >= 1,
                "{threads}: suites keep a thread: {b:?}"
            );
        }
        let mut r = Reserve::default();
        r.edit_lane.value = "100%".into();
        let d = Limits::from_config(&r)
            .expect("parses")
            .budget(&machine(8, 16));
        assert_eq!(
            d.expect_err("no room for suites").code.id,
            code::NO_BUDGET.id
        );
    }

    #[test]
    fn a_reserve_that_leaves_nothing_is_an_error() {
        let mut r = Reserve::default();
        r.cpu.value = "100%".into();
        let limits = Limits::from_config(&r).expect("parses");
        let b = limits
            .budget(&machine(8, 16))
            .expect("a percentage keeps one thread");
        assert_eq!(b.threads, 1);
        r.memory = Some(fast_gate_config::de::Sourced::default_value("100%".into()));
        let limits = Limits::from_config(&r).expect("parses");
        let d = limits.budget(&machine(8, 16)).expect_err("no memory left");
        assert_eq!(d.code.id, code::NO_BUDGET.id);
        r.memory = Some(fast_gate_config::de::Sourced::default_value("20%".into()));
        r.cpu.value = "64".into();
        let d = Limits::from_config(&r)
            .expect("parses")
            .budget(&machine(8, 16))
            .expect_err("more than the machine");
        assert_eq!(d.code.id, code::NO_BUDGET.id);
    }

    #[test]
    fn the_default_reserve_is_capped_and_still_honors_the_floor() {
        const GIB: u64 = 1 << 30;
        let mut reserve = Reserve::default();
        let sizes = [(16, (16 * GIB).div_ceil(5)), (40, 8 * GIB), (128, 8 * GIB)];
        for (total, expected) in sizes {
            let limit = Limits::from_config(&reserve).unwrap();
            assert_eq!(
                limit.budget(&machine(32, total)).unwrap().reserve_memory,
                expected
            );
        }
        reserve.memory_floor.value = "10GiB".into();
        let budget = Limits::from_config(&reserve)
            .unwrap()
            .budget(&machine(32, 128))
            .unwrap();
        assert_eq!((budget.reserve_memory, budget.floor), (10 * GIB, 10 * GIB));
    }

    #[test]
    fn a_configured_twenty_percent_or_zero_remains_explicit() {
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        for (value, expected) in [("20%", (128 * GIB).div_ceil(5)), ("0GiB", 0)] {
            std::fs::write(
                dir.path().join("config.toml"),
                format!("[reserve]\nmemory = \"{value}\"\n"),
            )
            .unwrap();
            let loaded = fast_gate_config::load_global(dir.path()).unwrap();
            let budget = Limits::from_config(&loaded.global.reserve)
                .unwrap()
                .budget(&machine(32, 128))
                .unwrap();
            assert_eq!(budget.reserve_memory, expected);
            assert_eq!(budget.floor, 3 * GIB / 2);
        }
    }

    #[test]
    fn a_hand_built_bad_value_is_an_error() {
        let mut r = Reserve::default();
        r.memory_floor.value = "lots".into();
        let d = Limits::from_config(&r).expect_err("bad");
        assert_eq!(d.code.id, code::BAD_AMOUNT.id);
    }
}
