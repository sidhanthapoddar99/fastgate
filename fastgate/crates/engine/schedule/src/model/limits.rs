//! The limits `[reserve]` in the global config sets, and the budget they leave on one machine.

use super::machine::Machine;
use super::record::Kept;
use fastgate_base::amount::{Amount, DiskFloor};
use fastgate_base::format::bytes;
use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// `[reserve]`, parsed: what fastgate keeps free on the machine and how long a run may wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub reserve_cpu: Amount,
    pub reserve_memory: Option<Amount>,
    pub memory_floor: Amount,
    pub disk_floor: DiskFloor,
    pub starve_after: Duration,
    /// Whether a run that is alone may borrow the threads `reserve_cpu` keeps.
    pub lends: bool,
}

impl Limits {
    /// The limits the global config's `[reserve]` sets, in its parsed form. The caller parses it,
    /// so the queue never reads config.
    pub fn new(
        reserve_cpu: Amount,
        reserve_memory: Option<Amount>,
        memory_floor: Amount,
        disk_floor: DiskFloor,
        starve_after: Duration,
    ) -> Self {
        Self {
            reserve_cpu,
            reserve_memory,
            memory_floor,
            disk_floor,
            starve_after,
            lends: false,
        }
    }

    /// These limits, with whether a run that is alone may borrow the threads they keep free.
    pub fn lending(self, lends: bool) -> Self {
        Self { lends, ..self }
    }

    /// The limits an empty `[reserve]` gives, for tests that need no config.
    #[cfg(any(test, feature = "test-defaults"))]
    pub fn test_defaults() -> Self {
        Self {
            reserve_cpu: Amount::Percent(25),
            reserve_memory: None,
            memory_floor: Amount::Count(3 << 29),
            disk_floor: DiskFloor::NORMAL,
            starve_after: Duration::from_secs(600),
            lends: false,
        }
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
                    bytes(reserve_memory),
                    bytes(machine.memory_total)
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
    /// A live lease protects only the part both the machine and this command reserve.
    pub fn shared_reserve(&self, machine: &Machine, own: Kept) -> Kept {
        Kept {
            threads: own
                .threads
                .min(self.reserve_threads(machine.threads.into()) as u32),
            memory: own.memory.min(self.reserve_bytes(machine.memory_total)),
            floor: own.floor.min(self.memory_floor.of(machine.memory_total)),
        }
    }

    fn reserve_threads(&self, total: u64) -> u64 {
        reserved_threads(self.reserve_cpu, total)
    }
}

/// The threads `reserve` keeps of `total`. A percentage scales with the machine and keeps a thread
/// for fastgate on the smallest one; a count is what was asked for, and may leave nothing.
pub fn reserved_threads(reserve: Amount, total: u64) -> u64 {
    match reserve {
        Amount::Percent(_) => reserve.of(total).min(total.saturating_sub(1)),
        Amount::Count(n) => n.min(total),
    }
}

/// The resolved reserve of the waiting caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingPolicy {
    /// A command-line choice can reduce its own room, never another caller's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<Kept>,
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
    /// CPU budget for measured work and grants still starting.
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
    /// The reserve is machine-wide. Cores the caller cannot use already
    /// leave that much room for the rest of the machine.
    pub fn on_cores(mut self, cores: u32) -> Self {
        self.threads = self.threads.min(cores);
        self.reserve_threads = self.reserve_threads.min(cores - self.threads);
        self
    }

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
    fn waiting_policy_ignores_a_field_it_does_not_know_without_writing_it() {
        let current = serde_json::json!({
            "kept": { "threads": 2, "memory": 128, "floor": 64 },
            "starve_after_ms": 12_000
        });
        let mut later = current.clone();
        later["added_by_a_later_version"] = serde_json::json!(25);

        let policy: WaitingPolicy = serde_json::from_value(later).expect("a later policy");
        assert_eq!(policy.kept.threads, 2);
        assert_eq!(policy.starve_after_ms, 12_000);
        assert_eq!(serde_json::to_value(policy).unwrap(), current);
    }

    #[test]
    fn the_strictest_reserve_and_floor_win() {
        let limits = Limits::test_defaults();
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
        let limits = Limits::test_defaults();
        let b = limits.budget(&machine(32, 123)).expect("budget");
        assert_eq!((b.threads, b.reserve_threads), (24, 8));
        assert_eq!(b.floor, 3 << 29);
        assert_eq!(b.memory, 115 << 30);
        assert_eq!(b.starve_after_ms, 600_000);
    }

    #[test]
    fn a_reserve_that_leaves_nothing_is_an_error() {
        let mut limits = Limits::test_defaults();
        limits.reserve_cpu = Amount::Percent(100);
        let b = limits
            .budget(&machine(8, 16))
            .expect("a percentage keeps one thread");
        assert_eq!(b.threads, 1);
        limits.reserve_memory = Some(Amount::Percent(100));
        let d = limits.budget(&machine(8, 16)).expect_err("no memory left");
        assert_eq!(d.code.id, code::NO_BUDGET.id);
        limits.reserve_memory = Some(Amount::Percent(20));
        limits.reserve_cpu = Amount::Count(64);
        let d = limits
            .budget(&machine(8, 16))
            .expect_err("more than the machine");
        assert_eq!(d.code.id, code::NO_BUDGET.id);
    }

    #[test]
    fn the_default_reserve_is_capped_and_still_honors_the_floor() {
        const GIB: u64 = 1 << 30;
        let mut limits = Limits::test_defaults();
        let sizes = [(16, (16 * GIB).div_ceil(5)), (40, 8 * GIB), (128, 8 * GIB)];
        for (total, expected) in sizes {
            assert_eq!(
                limits.budget(&machine(32, total)).unwrap().reserve_memory,
                expected
            );
        }
        limits.memory_floor = Amount::Count(10 * GIB);
        let budget = limits.budget(&machine(32, 128)).unwrap();
        assert_eq!((budget.reserve_memory, budget.floor), (10 * GIB, 10 * GIB));
    }

    #[test]
    fn a_configured_twenty_percent_or_zero_remains_explicit() {
        const GIB: u64 = 1 << 30;
        for (memory, expected) in [
            (Amount::Percent(20), (128 * GIB).div_ceil(5)),
            (Amount::Count(0), 0),
        ] {
            let mut limits = Limits::test_defaults();
            limits.reserve_memory = Some(memory);
            let budget = limits.budget(&machine(32, 128)).unwrap();
            assert_eq!(budget.reserve_memory, expected);
            assert_eq!(budget.floor, 3 * GIB / 2);
        }
    }
}
