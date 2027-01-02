//! What a run, and all runs together, may use and do use, from what a look at the queue has read.

use super::Running;
use crate::clock::boot_ms;
use crate::store::LaunchRecord;
use fastgate_base::allowance::{MemoryUse, Spent, ThreadUse, hundredths};
use fastgate_base::widths::{Kind, Widths};
use fastgate_schedule::model::{Budget, Machine};
use fastgate_schedule::schedule::{Live, reach};
use std::time::Duration;

/// What a run was allowed from one moment on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    /// Milliseconds since 1970.
    pub from_ms: u64,
    pub threads: u32,
    pub memory: u64,
}

/// The queue as one look read it.
#[derive(Clone, Copy)]
pub(super) struct Look<'a> {
    pub(super) now_ms: u64,
    pub(super) machine: &'a Machine,
    pub(super) budget: &'a Budget,
    pub(super) leases: &'a [Live],
}

/// What the record of a run says of its threads. A run of an older fastgate has less in it.
#[derive(Clone, Copy, Default)]
pub(super) struct Told<'a> {
    widths: Option<&'a Widths>,
    gave_way: bool,
}

impl<'a> Told<'a> {
    /// `record` counts only when it is the one of this registration, with the number `seq`.
    pub(super) fn of(record: Option<&'a LaunchRecord>, seq: u64) -> Self {
        let own = record.filter(|record| record.registered == Some(seq));
        own.map_or_else(Self::default, |record| Self {
            widths: Some(&record.widths),
            gave_way: record.gave_way,
        })
    }

    /// What the run has used of what it was allowed. `None` without a counter of its own, and where
    /// the record does not say what it was allowed at each moment.
    pub(super) fn spent(self, live: &Live) -> Option<Spent> {
        Some(Spent {
            cpu: Duration::from_micros(live.cpu_us?),
            allowed: self.widths?.thread_time_until(boot_ms())?,
        })
    }

    /// Each change of what the run was allowed, from its start on.
    pub(super) fn allowed(self, now_ms: u64) -> Vec<Allowed> {
        let booted_ms = now_ms.saturating_sub(boot_ms());
        let entries = self.widths.into_iter().flat_map(|widths| &widths.entries);
        entries
            .filter(|width| width.kind != Kind::Waited)
            .map(|width| Allowed {
                from_ms: booted_ms.saturating_add(width.at_ms),
                threads: width.threads,
                memory: width.memory_bytes,
            })
            .collect()
    }
}

impl Look<'_> {
    /// `ended`: only the services of the run are left, so nothing holds it back.
    pub(super) fn threads(&self, live: &Live, told: Told<'_>, ended: bool) -> ThreadUse {
        let reach = reach(self.machine, self.leases, live, told.gave_way);
        ThreadUse {
            maximum: reach.most,
            allowed_now: live.charged_threads(),
            busy: live.cpu_threads.map(hundredths),
            used: told.spent(live).and_then(Spent::used),
            held_back_by: if ended { None } else { reach.held_back_by },
        }
    }

    pub(super) fn memory(&self, live: &Live) -> MemoryUse {
        let held = live.lease.grant.memory;
        // Without a slice nobody can raise the limit of a run.
        let grows = live.lease.ticket.ask.grow.filter(|_| live.slice.is_some());
        let most = grows.and_then(|growth| growth.live).unwrap_or(0);
        MemoryUse {
            maximum: most.min(self.budget.memory).max(held),
            allowed_now: held,
            in_use: live.memory_now,
        }
    }
}

/// All runs together. A run inside another one's grant is part of that one. A number that is not
/// known of each run is not known of all.
pub fn of_all(budget: &Budget, runs: &[Running]) -> (ThreadUse, MemoryUse) {
    let charged = || runs.iter().filter(|run| run.machine_charge && !run.claim);
    let allowed_now = charged()
        .map(|run| run.threads)
        .fold(0, u32::saturating_add);
    let busy: Option<f64> = charged().map(|run| run.cpu_threads).sum();
    let spent = charged()
        .map(|run| run.spent)
        .try_fold(Spent::default(), |all, spent| Some(all.and(spent?)));
    let threads = ThreadUse {
        // Idle threads can be shared without lowering the first run's limit.
        // Adding those limits must never manufacture a larger budget.
        maximum: budget.threads,
        allowed_now,
        // An empty float sum is -0.0, which a document would write as "-0.0".
        busy: busy.map(|busy| hundredths(busy) + 0.0),
        used: spent.and_then(Spent::used),
        held_back_by: None,
    };
    let held = charged().map(|run| run.memory).fold(0, u64::saturating_add);
    let memory = MemoryUse {
        maximum: budget.memory.max(held),
        allowed_now: held,
        in_use: charged().map(|run| run.memory_now).sum(),
    };
    (threads, memory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::allowance::HeldBack;
    use fastgate_base::widths::Width;
    use fastgate_schedule::model::{Growth, Lease, Ticket};

    const GIB: u64 = 1 << 30;

    /// A run that can use any number of threads and started on 4 of them, 10 s ago.
    fn live(run: &str) -> Live {
        Live {
            lease: Lease::fixture(Ticket::fixture(run, u32::MAX, 8 * GIB), 4),
            memory_now: Some(5 * GIB),
            held: 0,
            in_limits: 0,
            promised: None,
            cpu_threads: Some(3.456),
            cpu_us: Some(30_000_000),
            remaining_threads: None,
            age_ms: 10_000,
            grown_ms: None,
            narrowed_at_ms: None,
            slice: Some("/slice".into()),
        }
    }

    /// The record of a run that had these threads, each since so many seconds.
    fn record(threads: &[(u64, u32)]) -> LaunchRecord {
        let now = boot_ms();
        let mut record = LaunchRecord::admitted();
        record.registered = Some(0);
        for (nth, &(ago, threads)) in threads.iter().enumerate() {
            record.widths.push(Width {
                kind: if nth == 0 {
                    Kind::Started
                } else {
                    Kind::Changed
                },
                at_ms: now.saturating_sub(ago * 1_000),
                threads,
                memory_bytes: 8 * GIB,
                runner_memory_bytes: None,
                service_memory_bytes: None,
                queue_saw: None,
            });
        }
        record
    }

    /// What `leases[0]` uses on 32 threads and 64 GiB, all of them in the budget.
    fn of(leases: &[Live], record: Option<&LaunchRecord>) -> (ThreadUse, MemoryUse) {
        let machine = Machine::fixed(32, 64 * GIB, 64 * GIB);
        let live = &leases[0];
        let budget = live.lease.ticket.policy.budget(&machine);
        let look = Look {
            now_ms: 1_000_000_000,
            machine: &machine,
            budget: &budget,
            leases,
        };
        let told = Told::of(record, live.lease.ticket.seq);
        (look.threads(live, told, false), look.memory(live))
    }

    #[test]
    fn a_run_that_grew_has_used_its_part_of_what_it_was_allowed_at_each_moment() {
        // 4 threads for 5 s and 8 for 5 s are 60 thread-seconds, and it worked for 30 s.
        let mut own = live("a");
        own.lease.grant.threads = 8;
        let (threads, _) = of(&[own], Some(&record(&[(10, 4), (5, 8)])));
        let used = threads.used.expect("both are known");
        assert!((0.48..=0.5).contains(&used), "{used}");
        assert_eq!((threads.maximum, threads.allowed_now), (32, 8));
        assert_eq!(threads.busy, Some(3.46));
        assert_eq!(threads.held_back_by, None, "nobody knows why");
    }

    #[test]
    fn a_run_without_the_memory_for_more_says_so_and_what_it_may_still_get() {
        let mut own = live("a");
        own.lease.ticket.ask.grow = Some(Growth {
            per_thread: 2 * GIB,
            most: 8 * GIB,
            live: Some(40 * GIB),
            ..Default::default()
        });
        let mut other = live("b");
        other.lease.grant.memory = 56 * GIB;
        let (threads, memory) = of(&[own.clone(), other], None);
        assert_eq!(threads.held_back_by, Some(HeldBack::Memory));
        let told = (memory.maximum, memory.allowed_now, memory.in_use);
        assert_eq!(told, (40 * GIB, 8 * GIB, Some(5 * GIB)));
        // Nobody can raise the limit of a run without a slice.
        own.slice = None;
        assert_eq!(of(&[own], None).1.maximum, 8 * GIB);
    }

    #[test]
    fn a_record_that_says_less_gives_no_share() {
        let whole = record(&[(10, 4)]);
        let used = |record: Option<&LaunchRecord>| of(&[live("a")], record).0.used;
        assert!(used(Some(&whole)).is_some());
        assert_eq!(used(None), None);
        assert_eq!(used(Some(&record(&[]))), None, "of an older fastgate");
        let mut later = whole.clone();
        later.registered = Some(7);
        assert_eq!(used(Some(&later)), None, "of another run with its name");
        let mut own = live("a");
        own.cpu_us = None;
        assert_eq!(of(&[own], Some(&whole)).0.used, None, "it has no counter");
    }

    #[test]
    fn each_change_stands_at_its_own_time() {
        let record = record(&[(10, 4), (5, 8)]);
        let allowed = Told::of(Some(&record), 0).allowed(1_000_000_000);
        let threads: Vec<u32> = allowed.iter().map(|it| it.threads).collect();
        assert_eq!(threads, [4, 8]);
        for (it, ago) in allowed.iter().zip([10_000, 5_000]) {
            let off = it.from_ms.abs_diff(1_000_000_000 - ago);
            assert!(off < 1_000, "{off} ms off");
        }
    }
}
