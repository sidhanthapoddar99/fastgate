//! What one target's launcher did, by kind of work: the build calls a runner timed, the test
//! processes it ran, the CPU its native cases used, and the time its tools said they waited on a
//! lock. The CPU sampler reads it beside the target's cgroup counter, because native cases run
//! outside that cgroup and report their CPU only when they end.

use super::{busy::Activity, clock};
use crate::case::CaseId;
use crate::running::Running;
use fastgate_base::sync::lock;
use fastgate_diag::room::Room;
use fastgate_exec::process::room::Waits;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The compiler jobs of a target's build calls. A build that starts on few of them can get more
/// while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompilerJobs {
    /// The jobs that a call started with, the fewest of them when there were several.
    pub start: u32,
    /// The most that one could use at any time.
    pub most: u32,
}

/// Where a target's time went, as its launcher saw it, on the target's own [`clock`]. Each part is
/// `None` when the target did no work of that kind, or no runner timed it.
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
    /// The compiler jobs of the build calls, when the run sets them.
    pub jobs: Option<CompilerJobs>,
}

impl CompilerJobs {
    /// Two build calls of one target together.
    fn and(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            most: self.most.max(other.most),
        }
    }
}

impl Phases {
    /// Two passes or parts of one target together: each time summed, and absent only when it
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
            jobs: both(self.jobs, other.jobs),
        }
    }
}

fn both(one: Option<CompilerJobs>, other: Option<CompilerJobs>) -> Option<CompilerJobs> {
    one.zip(other)
        .map(|(one, other)| one.and(other))
        .or(one)
        .or(other)
}

impl super::Launcher {
    /// Runs `build`, one build call of the target's runner, and counts its wall time and the
    /// slice's CPU while it runs as the target's build.
    pub fn building<T>(&self, build: impl FnOnce() -> T) -> T {
        let started = clock::now();
        self.work.build_started();
        let out = build();
        self.work
            .build_ended(clock::now().saturating_duration_since(started));
        out
    }

    /// Runs `test`, test work the target's runner starts as a producer, and counts it in the
    /// target's test span.
    pub fn testing<T>(&self, test: impl FnOnce() -> T) -> T {
        self.work.test_started(clock::now());
        let out = test();
        self.work.test_ended(clock::now());
        out
    }

    /// Where a runner says which of the target's tests run now. Every runner that knows when a test
    /// starts says it, so a run can name one that hangs.
    pub fn running(&self) -> &Arc<Running> {
        &self.work.running
    }

    /// Every start of this launcher is the test `id`, so that test runs while a start does.
    pub(crate) fn runs_whole(&mut self, id: CaseId) {
        self.whole = Some(id);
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

    /// A build call ended that had these compiler `jobs`, when the run set them. The log says so when
    /// it got more while it ran.
    pub fn compiled(&self, jobs: Option<CompilerJobs>) {
        if let Some(CompilerJobs { start, most }) = jobs.filter(|jobs| jobs.most > jobs.start) {
            self.note(&format!(
                "fastgate: the build started with {start} of its compiler jobs and got up to {most}"
            ));
        }
        self.work.compiled(jobs);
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
    /// The tests that run now, as far as the runner says.
    pub(super) running: Arc<Running>,
    pub(super) waits: Waits,
}

#[derive(Debug, Default)]
struct Record {
    activity: Activity,
    build: Option<Duration>,
    lock_wait: Option<Duration>,
    jobs: Option<CompilerJobs>,
    tests_live: u64,
    /// When the first of the live test processes started.
    testing_since: Option<Instant>,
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
            jobs: r.jobs,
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

    fn compiled(&self, jobs: Option<CompilerJobs>) {
        let mut r = self.record();
        r.jobs = both(r.jobs, jobs);
    }

    pub(super) fn waited_on_lock(&self, wait: Duration) {
        let mut r = self.record();
        r.lock_wait = Some(r.lock_wait.unwrap_or_default() + wait);
    }

    pub(super) fn test_started(&self, at: Instant) {
        let mut r = self.record();
        r.tests_live += 1;
        r.testing_since.get_or_insert(at);
    }

    pub(super) fn test_ended(&self, at: Instant) {
        let mut r = self.record();
        r.tests_live = r.tests_live.saturating_sub(1);
        if r.tests_live == 0
            && let Some(since) = r.testing_since.take()
        {
            let span = at.saturating_duration_since(since);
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
        self.test_ended(at);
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
mod waits;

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
    fn a_targets_builds_tell_the_narrowest_start_and_the_widest_moment() {
        let work = Work::default();
        work.compiled(None);
        assert_eq!(work.phases().jobs, None);
        for (start, most) in [(4, 4), (1, 6)] {
            work.compiled(Some(CompilerJobs { start, most }));
        }
        work.compiled(None);
        assert_eq!(work.phases().jobs, Some(CompilerJobs { start: 1, most: 6 }));
    }

    #[test]
    fn parts_add_each_phase_and_keep_an_absent_one_absent() {
        let a = Phases {
            build: Some(ms(5)),
            test: None,
            lock_wait: Some(ms(1)),
            jobs: Some(CompilerJobs { start: 1, most: 8 }),
        };
        let b = Phases {
            build: Some(ms(7)),
            test: Some(ms(3)),
            lock_wait: None,
            jobs: Some(CompilerJobs { start: 4, most: 4 }),
        };
        assert_eq!(
            a.and(b),
            Phases {
                build: Some(ms(12)),
                test: Some(ms(3)),
                lock_wait: Some(ms(1)),
                jobs: Some(CompilerJobs { start: 1, most: 8 }),
            }
        );
        assert_eq!(Phases::default().and(Phases::default()), Phases::default());
    }
}
