//! How long a waiting run has turned down a width it was offered.

use fastgate_schedule::schedule::{Reason, Verdict};
use std::time::{Duration, Instant};

/// The time in which the queue offered the run too few threads and it waited for its floor.
#[derive(Default)]
pub(super) struct Settling {
    /// What such waits took before the one that goes on now.
    spent: Duration,
    /// When that one began.
    since: Option<Instant>,
}

impl Settling {
    pub(super) fn waited(&self, now: Instant) -> Duration {
        let current = self.since.map(|at| now.saturating_duration_since(at));
        self.spent.saturating_add(current.unwrap_or_default())
    }

    /// Notes what the look at `now` decided. While nothing is offered, or while a run that ends soon
    /// gets it done sooner, the time stands still. Otherwise it would be used up before the first
    /// chance to start on the floor, and the run would keep whatever it is offered then for life.
    pub(super) fn note(&mut self, verdict: &Verdict, now: Instant) {
        let settles = matches!(
            verdict,
            Verdict::Waits {
                reason: Reason::Narrow { .. },
                ..
            }
        );
        if settles {
            self.since.get_or_insert(now);
        } else {
            self.spent = self.waited(now);
            self.since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::amount::Amount;
    use fastgate_schedule::model::{Lease, Limits, Machine, Pace, Ticket};
    use fastgate_schedule::schedule::{self, Live, Patience, Waiter};

    const GIB: u64 = 1 << 30;

    /// A suite that asks for every thread of its machine and looks at the queue again and again.
    struct Suite {
        machine: Machine,
        ticket: Ticket,
        settling: Settling,
        start: Instant,
    }

    impl Suite {
        fn on(threads: u32) -> Self {
            let mut ticket = Ticket::fixture("suite", threads, 4 * GIB);
            ticket.ask.threads_min = 1;
            ticket.pace = Some(Pace {
                wall_ms: 200_000,
                millithreads: threads * 800,
            });
            Self {
                machine: Machine::fixed(threads, 128 * GIB, 120 * GIB),
                ticket,
                settling: Settling::default(),
                start: Instant::now(),
            }
        }

        /// What it does at `ms` with all but `free` threads busy, beside `leases`.
        fn look(&mut self, ms: u64, free: u32, leases: &[Live]) -> Verdict {
            let limits = Limits {
                reserve_cpu: Amount::Count(0),
                ..Limits::fixture(GIB)
            };
            let now = self.start + Duration::from_millis(ms);
            let held: u32 = leases.iter().map(Live::charged_threads).sum();
            self.machine.busy_threads = f64::from(self.machine.threads - free - held);
            let budget = limits.budget(&self.machine).unwrap();
            self.ticket.policy.kept = budget.kept();
            let waited = self.settling.waited(now).as_millis();
            let waiter = Waiter {
                ticket: self.ticket.clone(),
                bounds: Vec::new(),
                patience: Patience::Since(waited.try_into().unwrap()),
            };
            let plan = schedule::plan(&budget, &self.machine, leases, &[waiter], ms);
            let verdict = plan.entries[0].1.clone();
            self.settling.note(&verdict, now);
            verdict
        }

        /// How long it still waits for its floor at that look.
        fn left(&mut self, ms: u64, free: u32) -> u64 {
            match self.look(ms, free, &[]) {
                Verdict::Waits {
                    reason: Reason::Narrow { within_ms, .. },
                    ..
                } => within_ms,
                verdict => panic!("at {ms} ms: {verdict:?}"),
            }
        }
    }

    /// It waits 50 s for a run that ends soon, and then something else holds what that run held.
    #[test]
    fn a_wait_for_a_run_that_ends_soon_leaves_the_wait_for_the_floor() {
        let mut ending = Ticket::fixture("ending", 28, GIB);
        ending.expected_ms = Some(60_000);
        let mut ending = Live {
            age_ms: 0,
            grown_ms: None,
            narrowed_at_ms: None,
            memory_now: None,
            held: 0,
            in_limits: 0,
            promised: None,
            cpu_threads: None,
            cpu_us: None,
            remaining_threads: None,
            slice: None,
            lease: Lease::fixture(ending, 28),
        };
        let mut suite = Suite::on(32);
        for ms in (0..50_000).step_by(5_000) {
            ending.age_ms = ms;
            let verdict = suite.look(ms, 4, std::slice::from_ref(&ending));
            assert!(
                matches!(
                    verdict,
                    Verdict::Waits {
                        reason: Reason::Threads { free: 4, .. },
                        ..
                    }
                ),
                "at {ms} ms: {verdict:?}"
            );
        }
        assert_eq!(suite.left(50_000, 4), 10_000);
        assert_eq!(suite.left(59_999, 4), 1);
        let started = suite.look(60_000, 4, &[]);
        assert!(
            matches!(started, Verdict::Granted { threads: 4, .. }),
            "{started:?}"
        );
    }

    /// Another run takes the one thread it was offered, and gives it back after a minute.
    #[test]
    fn the_time_without_an_offer_is_no_part_of_the_wait_for_the_floor() {
        let mut suite = Suite::on(8);
        assert_eq!(suite.left(0, 1), 10_000);
        assert_eq!(suite.left(2_000, 1), 8_000);
        for ms in (3_000..60_000).step_by(1_000) {
            let verdict = suite.look(ms, 0, &[]);
            assert!(matches!(verdict, Verdict::Waits { .. }), "{verdict:?}");
        }
        // The offers add up, or a run whose offers come and go would never start.
        assert_eq!(suite.left(60_000, 1), 7_000);
        assert_eq!(suite.left(66_999, 1), 1);
        let started = suite.look(67_000, 1, &[]);
        assert!(
            matches!(started, Verdict::Granted { threads: 1, .. }),
            "{started:?}"
        );
    }
}
