//! The limits `[reserve]` in the global config sets, and the budget they leave on one machine.

use super::record::Kept;
use crate::machine::Machine;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_workspace::config::amount::{self, Amount, Unit};
use fastgate_workspace::config::global::Reserve;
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
    pub starve_after: Duration,
}

impl Limits {
    pub fn from_config(r: &Reserve) -> fastgate_diag::Result<Self> {
        let parse = |text: &str, unit, key: &str| {
            amount::parse(text, unit).map_err(|why| bad(key, text, &why))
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
            starve_after: fastgate_workspace::config::build::duration::parse(starve)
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
    /// is an error, because some run would wait forever.
    pub fn budget(&self, machine: &Machine) -> fastgate_diag::Result<Budget> {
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
                     free, which leaves fastgate nothing",
                    crate::bytes(reserve_memory),
                    crate::bytes(machine.memory_total)
                ),
            )));
        }
        Ok(Budget {
            threads: threads as u32,
            memory,
            reserve_threads: reserve_threads as u32,
            reserve_memory,
            floor: self.memory_floor.of(machine.memory_total),
            starve_after_ms: self.starve_after.as_millis() as u64,
        })
    }
}

impl Limits {
    /// The threads the reserve keeps of `total`. A percentage scales with the machine and keeps a
    /// thread for fastgate on the smallest one; a count is what was asked for, and may leave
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

/// The resolved reserve of the waiting caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingPolicy {
    pub kept: Kept,
    pub starve_after_ms: u64,
}

impl WaitingPolicy {
    pub fn budget(&self, machine: &Machine) -> Budget {
        let threads = machine.threads.saturating_sub(self.kept.threads);
        let memory = machine.memory_total.saturating_sub(self.kept.memory);
        Budget {
            threads,
            memory,
            reserve_threads: self.kept.threads,
            reserve_memory: self.kept.memory,
            floor: self.kept.floor,
            starve_after_ms: self.starve_after_ms,
        }
    }
}

/// What fastgate may use on this machine: everything but the reserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Budget {
    /// Threads fastgate's runs may hold at once.
    pub threads: u32,
    /// Bytes fastgate's runs may hold at once.
    pub memory: u64,
    pub reserve_threads: u32,
    pub reserve_memory: u64,
    /// No run starts while available memory is below this.
    pub floor: u64,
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
    /// and floor any of them keeps free.
    pub fn strictest<'a>(mut self, others: impl IntoIterator<Item = &'a Kept>) -> Self {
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
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_policy_accepts_old_edit_lane_without_writing_it() {
        let current = serde_json::json!({
            "kept": { "threads": 2, "memory": 128, "floor": 64 },
            "starve_after_ms": 12_000
        });
        let mut earlier = current.clone();
        earlier["edit_lane"] = serde_json::json!(25);

        let policy: WaitingPolicy = serde_json::from_value(earlier).expect("old v4 policy");
        assert_eq!(policy.kept.threads, 2);
        assert_eq!(policy.starve_after_ms, 12_000);
        assert_eq!(serde_json::to_value(policy).unwrap(), current);
    }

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
        assert_eq!(b.floor, 8 << 30);
        assert_eq!(
            own.strictest([&lax]),
            own,
            "a laxer reserve changes nothing"
        );
        assert_eq!(own.strictest([&own.kept()]), own);
    }

    fn machine(threads: u32, gib: u64) -> Machine {
        Machine::fixed(threads, gib << 30, gib << 30)
    }

    #[test]
    fn the_defaults_leave_three_quarters_of_the_threads() {
        let limits = Limits::from_config(&Reserve::default()).expect("defaults parse");
        let b = limits.budget(&machine(32, 123)).expect("budget");
        assert_eq!((b.threads, b.reserve_threads), (24, 8));
        assert_eq!(b.floor, 3 << 29);
        assert_eq!(b.memory, 115 << 30);
        assert_eq!(b.starve_after_ms, 600_000);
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
        r.memory = Some(fastgate_workspace::config::de::Sourced::default_value(
            "100%".into(),
        ));
        let limits = Limits::from_config(&r).expect("parses");
        let d = limits.budget(&machine(8, 16)).expect_err("no memory left");
        assert_eq!(d.code.id, code::NO_BUDGET.id);
        r.memory = Some(fastgate_workspace::config::de::Sourced::default_value(
            "20%".into(),
        ));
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
                dir.path().join("fastgate.toml"),
                format!("[reserve]\nmemory = \"{value}\"\n"),
            )
            .unwrap();
            let loaded = fastgate_workspace::config::load_global(dir.path()).unwrap();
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
