//! What one target's launcher did, by kind of work: the build calls a runner timed, the test
//! processes it ran, the CPU its native cases used, and the time its tools said they waited on a
//! lock. The CPU sampler reads it beside the target's cgroup counter, because native cases run
//! outside that cgroup and report their CPU only when they end.

use super::busy::Activity;
use fastgate_base::sync::lock;
use fastgate_diag::room::Room;
use fastgate_exec::process::room::Waits;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where a target's time went, as its launcher saw it. Each part is `None` when the target did
/// no work of that kind, or no runner timed it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Phases {
    /// The build calls' wall time, summed.
    pub build: Option<Duration>,
    /// The time in which at least one test process ran. A target can test what its build has
    /// finished and then wait for the rest of it, which other targets may share.
    pub test: Option<Duration>,
    /// How long the build tool said it waited on a file lock, summed over the calls a runner
    /// watched; zero when it watched and the tool never waited.
    pub lock_wait: Option<Duration>,
}

impl Phases {
    /// Two passes or parts of one target together: each part summed, and absent only when it
    /// is absent from both.
    pub fn and(self, other: Self) -> Self {
        let add = |a: Option<Duration>, b: Option<Duration>| match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        Self {
            build: add(self.build, other.build),
            test: add(self.test, other.test),
            lock_wait: add(self.lock_wait, other.lock_wait),
        }
    }
}

impl super::Launcher {
    /// Runs `build`, one build call of the target's runner, and counts its wall time and the
    /// slice's CPU while it runs as the target's build.
    pub fn building<T>(&self, build: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        self.work.build_started();
        let out = build();
        let wall = started.elapsed();
        let waited = self.work.waits.here_since(started);
        self.work.build_ended(wall.saturating_sub(waited));
        out
    }

    /// Runs `test`, test work the target's runner starts as a producer, and counts it in the
    /// target's test span.
    pub fn testing<T>(&self, test: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        self.work.test_started(started);
        let out = test();
        let waited = self.work.waits.here_since(started);
        self.work.test_ended(Instant::now(), waited);
        out
    }

    /// How long the target's starts waited until the machine had room for them, and what the
    /// longest wait was for. Waits at the same time count once.
    pub fn start_wait(&self) -> Option<Room> {
        self.work.waits.whole()
    }

    /// The runner's tool said it waited this long on a file lock.
    pub fn waited_on_lock(&self, wait: Duration) {
        self.work.waited_on_lock(wait);
    }

    /// Where the target's time went so far, over every pass.
    pub fn phases(&self) -> Phases {
        self.work.phases()
    }
}

/// The launcher's running record, shared with the CPU sampler.
#[derive(Debug, Default)]
pub(super) struct Work {
    record: Mutex<Record>,
    pub(super) waits: Waits,
}

#[derive(Debug, Default)]
struct Record {
    activity: Activity,
    build: Option<Duration>,
    lock_wait: Option<Duration>,
    tests_live: u64,
    /// When the first of the live test processes started.
    testing_since: Option<Instant>,
    /// How many tests the current span held, whether or not they still run.
    spanned: u64,
    tested: Option<Duration>,
}

impl Work {
    fn record(&self) -> std::sync::MutexGuard<'_, Record> {
        lock(&self.record)
    }

    pub(super) fn activity(&self) -> Activity {
        self.record().activity
    }

    pub(super) fn phases(&self) -> Phases {
        let r = self.record();
        Phases {
            build: r.build,
            test: r.tested,
            lock_wait: r.lock_wait,
        }
    }

    pub(super) fn build_started(&self) {
        let mut r = self.record();
        r.activity.builds_started += 1;
        r.activity.builds_live += 1;
    }

    pub(super) fn build_ended(&self, wall: Duration) {
        let mut r = self.record();
        r.activity.builds_live = r.activity.builds_live.saturating_sub(1);
        r.build = Some(r.build.unwrap_or_default() + wall);
    }

    pub(super) fn waited_on_lock(&self, wait: Duration) {
        let mut r = self.record();
        r.lock_wait = Some(r.lock_wait.unwrap_or_default() + wait);
    }

    pub(super) fn test_started(&self, at: Instant) {
        let mut r = self.record();
        r.tests_live += 1;
        r.spanned += 1;
        r.testing_since.get_or_insert(at);
    }

    /// A test ended, whose start had `waited` for room. A test that ran alone tested nothing
    /// meanwhile.
    pub(super) fn test_ended(&self, at: Instant, waited: Duration) {
        let mut r = self.record();
        r.tests_live = r.tests_live.saturating_sub(1);
        if r.tests_live == 0
            && let Some(since) = r.testing_since.take()
        {
            let alone = std::mem::take(&mut r.spanned) == 1;
            let waited = if alone { waited } else { Duration::ZERO };
            let span = at.saturating_duration_since(since).saturating_sub(waited);
            r.tested = Some(r.tested.unwrap_or_default() + span);
        }
    }

    pub(super) fn case_started(&self, at: Instant) {
        self.test_started(at);
        let mut r = self.record();
        r.activity.cases_started += 1;
        r.activity.cases_live += 1;
    }

    /// A native case ended, with the CPU its process tree used, or `None` when it could not be
    /// read, which leaves every span that saw it end unmeasured.
    pub(super) fn case_ended(&self, at: Instant, cpu: Option<Duration>) {
        self.test_ended(at, Duration::ZERO);
        let mut r = self.record();
        let a = &mut r.activity;
        a.cases_live = a.cases_live.saturating_sub(1);
        match cpu.and_then(|cpu| u64::try_from(cpu.as_micros()).ok()) {
            Some(usec) => a.case_usec = a.case_usec.saturating_add(usec),
            None => a.case_unknown += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_launcher_that_did_nothing_reports_no_phase_never_zero() {
        assert_eq!(Work::default().phases(), Phases::default());
    }

    #[test]
    fn builds_and_lock_waits_sum_and_tests_that_overlap_count_once() {
        let work = Work::default();
        let t0 = Instant::now();
        work.build_started();
        assert_eq!(work.activity().builds_live, 1);
        work.waited_on_lock(ms(300));
        work.build_ended(ms(900));
        work.build_started();
        work.build_ended(ms(100));
        work.case_started(t0);
        work.case_started(t0 + ms(50));
        work.case_ended(t0 + ms(1_000), Some(ms(1_000)));
        work.case_ended(t0 + ms(1_200), Some(ms(950)));
        let phases = work.phases();
        assert_eq!(phases.build, Some(ms(1_000)));
        assert_eq!(phases.lock_wait, Some(ms(300)));
        assert_eq!(phases.test, Some(ms(1_200)));
        let activity = work.activity();
        assert_eq!(activity.builds_started, 2);
        assert_eq!((activity.builds_live, activity.cases_live), (0, 0));
        assert_eq!(activity.cases_started, 2);
        assert_eq!(activity.case_usec, 1_950_000);
        assert_eq!(activity.case_unknown, 0);
    }

    /// The first binary of a build can run its tests long before the last one is linked.
    #[test]
    fn a_wait_between_tests_is_no_testing() {
        let work = Work::default();
        let t0 = Instant::now();
        work.case_started(t0);
        work.case_ended(t0 + ms(20), None);
        work.case_started(t0 + ms(6_000));
        work.case_ended(t0 + ms(6_030), None);
        assert_eq!(work.phases().test, Some(ms(50)));
    }

    #[test]
    fn a_case_with_no_cpu_reading_is_counted_as_unknown() {
        let work = Work::default();
        let t0 = Instant::now();
        work.case_started(t0);
        work.case_ended(t0 + ms(10), None);
        assert_eq!(work.activity().case_unknown, 1);
        assert_eq!(work.activity().case_usec, 0);
    }

    #[test]
    fn a_test_that_waited_for_room_alone_tested_nothing_meanwhile() {
        let work = Work::default();
        let now = Instant::now();
        work.test_started(now);
        work.test_ended(now + ms(9_000), ms(7_000));
        assert_eq!(work.phases().test, Some(ms(2_000)));
        // Another test ran while this one waited.
        work.case_started(now + ms(10_000));
        work.test_started(now + ms(10_000));
        work.case_ended(now + ms(11_000), None);
        work.test_ended(now + ms(12_000), ms(500));
        assert_eq!(work.phases().test, Some(ms(4_000)));
    }

    #[test]
    fn parts_add_each_phase_and_keep_an_absent_one_absent() {
        let a = Phases {
            build: Some(ms(5)),
            test: None,
            lock_wait: Some(ms(1)),
        };
        let b = Phases {
            build: Some(ms(7)),
            test: Some(ms(3)),
            lock_wait: None,
        };
        assert_eq!(
            a.and(b),
            Phases {
                build: Some(ms(12)),
                test: Some(ms(3)),
                lock_wait: Some(ms(1)),
            }
        );
        assert_eq!(Phases::default().and(Phases::default()), Phases::default());
    }
}
