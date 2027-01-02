//! A machine whose CPU counters a test sets, for the thread that sets them.

use super::{Reading, registration_key};
use crate::clock::boot_ms;
use fastgate_base::kernel_files::CpuTicks;
use fastgate_base::time::now_ms;
use fastgate_schedule::schedule::Live;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Counters that run on as if the machine had kept the same threads busy since it started, and each
/// run since its grant.
#[derive(Clone, Default)]
pub(crate) struct Counters {
    pub(crate) cpus: u32,
    /// The threads the whole machine keeps busy, the ones of the leases included.
    pub(crate) busy: u32,
    /// The threads each run keeps busy. A run without an entry has no counter.
    pub(crate) runs: BTreeMap<&'static str, u32>,
}

#[derive(Default)]
struct Set {
    counters: Option<Counters>,
    /// The wall clock at boot, read once, so a run's counter moves with the boot clock alone.
    booted_at: u64,
    reads: usize,
    waits: usize,
    while_waiting: Option<Box<dyn Fn()>>,
}

thread_local! {
    static SET: RefCell<Set> = RefCell::default();
}

impl Counters {
    pub(crate) fn set(self) {
        SET.with_borrow_mut(|set| {
            *set = Set {
                counters: Some(self),
                booted_at: now_ms() - boot_ms(),
                ..Set::default()
            }
        });
    }

    fn at(&self, ms: u64, booted_at: u64, leases: &[Live]) -> Reading {
        // The kernel counts in steps of 10 ms.
        let ticks = CpuTicks {
            busy: ms * u64::from(self.busy) / 10,
            total: ms * u64::from(self.cpus) / 10,
            cpus: self.cpus,
        };
        let used: BTreeMap<_, _> = leases
            .iter()
            .filter_map(|l| {
                let threads = self.runs.get(l.lease.run().as_str())?;
                let ran = (booted_at + ms).saturating_sub(l.lease.grant.at_ms);
                Some((registration_key(l), ran * 1_000 * u64::from(*threads)))
            })
            .collect();
        Reading {
            since_ms: None,
            boot_ms: ms,
            ticks,
            before: used.clone(),
            after: used,
            allowed: Vec::new(),
            own_us: None,
        }
    }
}

pub(crate) fn is_set() -> bool {
    SET.with_borrow(|set| set.counters.is_some())
}

/// The readings taken and the windows waited for since the counters were set.
pub(crate) fn reads_and_waits() -> (usize, usize) {
    SET.with_borrow(|set| (set.reads, set.waits))
}

/// Calls `act` each time this thread waits for a window.
pub(crate) fn while_waiting(act: impl Fn() + 'static) {
    SET.with_borrow_mut(|set| set.while_waiting = Some(Box::new(act)));
}

pub(super) fn note_wait() {
    let act = SET.with_borrow_mut(|set| {
        set.waits += 1;
        set.while_waiting.take()
    });
    if let Some(act) = act {
        act();
        SET.with_borrow_mut(|set| set.while_waiting = Some(act));
    }
}

/// What the counters say now, with the count of running threads.
pub(super) fn reading(leases: &[Live]) -> Option<(Reading, Option<u32>)> {
    SET.with_borrow_mut(|set| {
        let counters = set.counters.as_ref()?;
        set.reads += 1;
        let now = counters.at(boot_ms(), set.booted_at, leases);
        Some((now, Some(counters.busy + 1)))
    })
}

impl crate::Store {
    /// Keeps one reading of `counters`, which this thread has set, taken `age_ms` ago.
    pub(crate) fn seed_cpu(&self, counters: &Counters, age_ms: u64, leases: &[Live]) {
        self.seed_windows(counters, &[age_ms], leases)
    }

    pub(crate) fn seed_windows(&self, counters: &Counters, ages: &[u64], leases: &[Live]) {
        let booted_at = SET.with_borrow(|set| set.booted_at);
        let now = boot_ms();
        let ring = super::Ring {
            format: fastgate_schedule::model::FORMAT,
            readings: ages
                .iter()
                .map(|age| counters.at(now - age, booted_at, leases))
                .collect(),
            boot_id: crate::store::boot_id().expect("boot").to_owned(),
        };
        self.write_ring(&ring, None).expect("seed");
    }
}
