//! How busy a target's processes kept the CPU: the CPU time its cgroup slice charged, the CPU its
//! native cases used, which run outside that slice and report their CPU when they end, and the
//! time in which none of them ran, from the slice's `cpu.stat` and the launcher's own record,
//! sampled while the target ran.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the counter is read while a target runs.
const EVERY: Duration = Duration::from_millis(100);

/// What one target's processes did with the CPU while it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Busy {
    /// CPU time, every core summed: the slice's and its native cases'.
    pub cpu: Duration,
    /// Time in which no process of the target used a CPU: each sample's interval less the CPU
    /// time charged in it, never below zero, and nothing for an interval in which a native case
    /// ran, because a case's CPU is known only once it ends. A lower bound: a burst on many cores
    /// looks like one busy core, and a case that slept counts as busy.
    pub waiting: Duration,
    /// The slice's CPU in the intervals in which a build call ran.
    pub build_cpu: Duration,
}

impl Busy {
    /// Two passes of one target, or its parts, together.
    pub fn and(self, other: Self) -> Self {
        Self {
            cpu: self.cpu + other.cpu,
            waiting: self.waiting + other.waiting,
            build_cpu: self.build_cpu + other.build_cpu,
        }
    }
}

/// Both passes measured, or unknown.
pub fn both(a: Option<Busy>, b: Option<Busy>) -> Option<Busy> {
    Some(a?.and(b?))
}

/// One read of the slice's CPU counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// No cgroup measures the target, or its counter could not be read.
    Unknown,
    /// The cgroup does not exist: before the first child, or once it was collected. Its
    /// processes use no CPU then.
    Absent,
    /// `usage_usec`, in microseconds.
    Usec(u64),
}

/// The launcher's own counters at one read: the work whose CPU the slice's counter does not show,
/// and the build calls in flight. Every count only grows, except the live ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Activity {
    /// The CPU of the native cases that ended, summed, in microseconds.
    pub case_usec: u64,
    /// Native cases that ended with no CPU reading.
    pub case_unknown: u64,
    pub cases_started: u64,
    pub cases_live: u64,
    pub builds_started: u64,
    pub builds_live: u64,
}

/// One read of a target: its slice's counter and its launcher's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub slice: Reading,
    pub activity: Activity,
}

impl From<Reading> for Sample {
    /// A target whose launcher runs no native case or build call of its own.
    fn from(slice: Reading) -> Self {
        Self {
            slice,
            activity: Activity::default(),
        }
    }
}

impl super::Launcher {
    /// The target's slice, for a reader on another thread.
    pub fn slice(&self) -> Option<std::sync::Arc<super::Slice>> {
        self.home.slice()
    }

    /// A reader of the slice's counter and the launcher's record together, for the sampler.
    pub fn sampler(&self) -> impl Fn() -> Sample + Send + Sync + use<> {
        let slice = self.slice();
        let work = std::sync::Arc::clone(&self.work);
        move || Sample {
            slice: reading(slice.as_deref()),
            activity: work.activity(),
        }
    }
}

/// The CPU counter of `slice` now, or unknown with no slice.
pub fn reading(slice: Option<&super::Slice>) -> Reading {
    counted(fastgate_exec::producer::slice_cpu(slice))
}

/// The CPU counter of `home` now: every producer of the homes nested in it counts there too.
pub fn home_reading(home: &fastgate_exec::producer::Home) -> Reading {
    counted(home.cpu())
}

fn counted(cpu: fastgate_exec::producer::Cpu) -> Reading {
    use fastgate_exec::producer::Cpu;
    match cpu {
        Cpu::Usec(usec) => Reading::Usec(usec),
        Cpu::Absent => Reading::Absent,
        Cpu::Unknown => Reading::Unknown,
    }
}

/// The samples of one span of a target summed, counted from the counters' values when the span
/// starts, because a second pass on the same slice finds the first pass's CPU time already
/// charged. Times are passed in, so it is tested on a fake clock.
#[derive(Debug)]
pub struct Tally {
    last_at: Instant,
    /// The counter at the last read of the cgroup there now; `None` while there is none, so a
    /// cgroup made after that counts from zero.
    counter: Option<u64>,
    activity: Activity,
    cpu_usec: u64,
    build_usec: u64,
    waiting: Duration,
    seen: bool,
    unknown: bool,
}

impl Tally {
    /// A span that starts at `at`, when the counters read `start`.
    pub fn new(at: Instant, start: impl Into<Sample>) -> Self {
        let start = start.into();
        let mut tally = Self {
            last_at: at,
            counter: None,
            activity: start.activity,
            cpu_usec: 0,
            build_usec: 0,
            waiting: Duration::ZERO,
            seen: false,
            unknown: false,
        };
        match start.slice {
            Reading::Usec(usec) => {
                tally.counter = Some(usec);
                tally.seen = true;
            }
            Reading::Absent => {}
            Reading::Unknown => tally.unknown = true,
        }
        tally
    }

    pub fn add(&mut self, at: Instant, sample: impl Into<Sample>) {
        let sample = sample.into();
        let charged = match sample.slice {
            Reading::Unknown => {
                self.unknown = true;
                0
            }
            Reading::Absent => {
                self.counter = None;
                0
            }
            Reading::Usec(usec) => self.charge(usec),
        };
        let (before, now) = (self.activity, sample.activity);
        let cases_ran = before.cases_live > 0 || now.cases_started != before.cases_started;
        let building = before.builds_live > 0 || now.builds_started != before.builds_started;
        let case_usec = now
            .case_usec
            .checked_sub(before.case_usec)
            .unwrap_or_else(|| {
                self.unknown = true;
                0
            });
        if now.case_unknown != before.case_unknown {
            self.unknown = true;
        }
        let spent = at.saturating_duration_since(self.last_at);
        if !cases_ran {
            self.waiting += spent.saturating_sub(Duration::from_micros(charged));
        }
        self.seen |= cases_ran;
        if building {
            self.build_usec = self.build_usec.saturating_add(charged);
        }
        self.cpu_usec = self
            .cpu_usec
            .saturating_add(charged)
            .saturating_add(case_usec);
        self.activity = now;
        self.last_at = at;
    }

    /// The CPU charged since the last read. A counter that went backwards was replaced between
    /// two reads, so the CPU the old one charged after the last read is lost: the span is
    /// unknown.
    fn charge(&mut self, usec: u64) -> u64 {
        self.seen = true;
        let from = self.counter.unwrap_or(0);
        self.counter = Some(usec);
        usec.checked_sub(from).unwrap_or_else(|| {
            self.unknown = true;
            0
        })
    }

    /// `None` unless the cgroup was read or a native case ran, no read failed, every case that
    /// ended reported its CPU and none still runs, because a missed read or a case still running
    /// could hide CPU time, and a target that never had a cgroup or a case was not measured.
    pub fn busy(&self) -> Option<Busy> {
        (self.seen && !self.unknown && self.activity.cases_live == 0).then(|| Busy {
            cpu: Duration::from_micros(self.cpu_usec),
            waiting: self.waiting,
            build_cpu: Duration::from_micros(self.build_usec),
        })
    }
}

/// Runs `work` while a second thread reads the counters every 100 ms, from a read just before
/// the work starts to one more when it returns. Unknown when no thread could be started.
pub fn watched<T>(
    read: &(dyn Fn() -> Sample + Sync),
    work: impl FnOnce() -> T,
) -> (T, Option<Busy>) {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut tally = Tally::new(Instant::now(), read());
        let sampler = std::thread::Builder::new()
            .name("fastgate cpu".into())
            .spawn_scoped(scope, || {
                while !stop.load(Ordering::Acquire) {
                    std::thread::park_timeout(EVERY);
                    tally.add(Instant::now(), read());
                }
                tally
            });
        // Stops the sampler even when the work panics, because the scope waits for it.
        let stopper = Stopper {
            stop: &stop,
            sampler: sampler.as_ref().ok().map(|s| s.thread().clone()),
        };
        let out = work();
        drop(stopper);
        let busy = sampler.ok().and_then(|sampler| {
            let mut tally = sampler.join().ok()?;
            tally.add(Instant::now(), read());
            tally.busy()
        });
        (out, busy)
    })
}

struct Stopper<'a> {
    stop: &'a AtomicBool,
    sampler: Option<std::thread::Thread>,
}

impl Drop for Stopper<'_> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(sampler) = &self.sampler {
            sampler.unpark();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn waiting_is_the_time_no_cpu_was_charged() {
        let t0 = Instant::now();
        let mut tally = Tally::new(t0, Reading::Absent);
        // Before the first child the cgroup is absent: no CPU, so waiting.
        tally.add(at(t0, 100), Reading::Absent);
        // A busy core for the whole 100 ms.
        tally.add(at(t0, 200), Reading::Usec(100_000));
        // Four cores for 25 ms each: as much CPU as the interval, so no waiting is counted.
        tally.add(at(t0, 300), Reading::Usec(200_000));
        // 30 ms of CPU in 100 ms: at least 70 ms with nothing running.
        tally.add(at(t0, 400), Reading::Usec(230_000));
        // Collected: its CPU is final, and the rest is waiting.
        tally.add(at(t0, 500), Reading::Absent);
        let busy = tally.busy().expect("measured");
        assert_eq!(busy.cpu, Duration::from_millis(230));
        assert_eq!(busy.waiting, Duration::from_millis(100 + 70 + 100));
    }

    #[test]
    fn a_target_never_measured_or_once_unread_is_unknown_never_zero() {
        let t0 = Instant::now();
        let mut never = Tally::new(t0, Reading::Absent);
        never.add(at(t0, 100), Reading::Absent);
        never.add(at(t0, 200), Reading::Absent);
        assert_eq!(never.busy(), None, "no cgroup was ever read");
        let mut missed = Tally::new(t0, Reading::Absent);
        missed.add(at(t0, 100), Reading::Usec(50_000));
        missed.add(at(t0, 200), Reading::Unknown);
        missed.add(at(t0, 300), Reading::Usec(90_000));
        assert_eq!(missed.busy(), None, "one failed read hides CPU time");
        assert_eq!(both(Some(Busy::default()), None), None);
    }

    #[test]
    fn a_second_pass_on_the_same_slice_counts_only_its_own_cpu() {
        // One slice, as a target's first pass and its neighbourhood pass share it: the counter
        // keeps the first pass's 4 s when the second starts.
        let counter = AtomicU64::new(0);
        let read = || Sample::from(Reading::Usec(counter.load(Ordering::SeqCst)));
        let ((), first) = watched(&read, || counter.store(4_000_000, Ordering::SeqCst));
        let ((), second) = watched(&read, || counter.store(4_500_000, Ordering::SeqCst));
        let (first, second) = (first.expect("measured"), second.expect("measured"));
        assert_eq!(first.cpu, Duration::from_millis(4_000));
        assert_eq!(second.cpu, Duration::from_millis(500), "not 4.5 s again");
        assert_eq!(
            both(Some(first), Some(second)).map(|b| b.cpu),
            Some(Duration::from_millis(4_500))
        );
        // The same on a fake clock, with its waiting: 500 ms of CPU in a second.
        let t0 = Instant::now();
        let mut tally = Tally::new(t0, Reading::Usec(4_000_000));
        tally.add(at(t0, 1_000), Reading::Usec(4_500_000));
        let busy = tally.busy().expect("measured");
        assert_eq!(busy.cpu, Duration::from_millis(500));
        assert_eq!(busy.waiting, Duration::from_millis(500));
    }

    #[test]
    fn a_counter_that_goes_back_is_unknown_and_a_new_cgroup_counts_from_zero() {
        let t0 = Instant::now();
        let mut back = Tally::new(t0, Reading::Usec(300_000));
        back.add(at(t0, 100), Reading::Usec(20_000));
        back.add(at(t0, 200), Reading::Usec(90_000));
        assert_eq!(
            back.busy(),
            None,
            "the old cgroup's last CPU was never read"
        );
        let mut remade = Tally::new(t0, Reading::Absent);
        remade.add(at(t0, 100), Reading::Usec(80_000));
        remade.add(at(t0, 200), Reading::Absent);
        remade.add(at(t0, 300), Reading::Usec(30_000));
        let busy = remade.busy().expect("measured");
        assert_eq!(busy.cpu, Duration::from_millis(110));
        assert_eq!(busy.waiting, Duration::from_millis(20 + 100 + 70));
    }

    #[test]
    fn a_panic_in_the_work_stops_the_sampler_and_reaches_the_caller() {
        let read = || Sample::from(Reading::Absent);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            watched(&read, || panic!("the work failed"))
        }));
        assert!(caught.is_err(), "the panic comes back instead of a hang");
    }

    #[test]
    fn the_watch_reads_while_the_work_runs_and_once_after() {
        let reads = AtomicU64::new(0);
        let read = || Sample::from(Reading::Usec(1_000 * reads.fetch_add(1, Ordering::Relaxed)));
        let (out, busy) = watched(&read, || {
            std::thread::sleep(Duration::from_millis(250));
            7
        });
        assert_eq!(out, 7);
        assert!(
            reads.load(Ordering::Relaxed) >= 2,
            "sampled during the work and at its end"
        );
        assert!(busy.expect("measured").cpu > Duration::ZERO);
    }

    fn sample(slice: Reading, activity: Activity) -> Sample {
        Sample { slice, activity }
    }

    #[test]
    fn two_cases_that_each_burn_a_core_for_a_second_count_two_seconds_of_cpu() {
        // The slice charged only the build; the cases ran outside it and reported their CPU
        // when they ended.
        let t0 = Instant::now();
        let mut tally = Tally::new(t0, Reading::Absent);
        let building = Activity {
            builds_started: 1,
            builds_live: 1,
            ..Activity::default()
        };
        tally.add(at(t0, 100), sample(Reading::Usec(80_000), building));
        let built = Activity {
            builds_live: 0,
            ..building
        };
        tally.add(at(t0, 200), sample(Reading::Usec(90_000), built));
        let running = Activity {
            cases_started: 2,
            cases_live: 2,
            ..built
        };
        tally.add(at(t0, 300), sample(Reading::Usec(90_000), running));
        tally.add(at(t0, 1_200), sample(Reading::Usec(90_000), running));
        let ended = Activity {
            cases_live: 0,
            case_usec: 2_000_000,
            ..running
        };
        tally.add(at(t0, 1_300), sample(Reading::Usec(90_000), ended));
        let busy = tally.busy().expect("measured");
        assert_eq!(busy.cpu, Duration::from_millis(2_090));
        assert_eq!(busy.build_cpu, Duration::from_millis(90));
        // Only the build's intervals can wait: each less the CPU charged in it. The cases'
        // intervals never do.
        assert_eq!(busy.waiting, Duration::from_millis(20 + 90));
        let wall = Duration::from_millis(1_300);
        let width = busy.cpu.as_secs_f64() / wall.as_secs_f64();
        assert!(width > 1.5, "about two cores, not zero: {width}");
    }

    #[test]
    fn a_case_with_no_cpu_reading_or_still_running_leaves_the_span_unknown() {
        let t0 = Instant::now();
        let mut unread = Tally::new(t0, Reading::Absent);
        let ended = Activity {
            cases_started: 1,
            case_unknown: 1,
            ..Activity::default()
        };
        unread.add(at(t0, 100), sample(Reading::Absent, ended));
        assert_eq!(unread.busy(), None, "its CPU was never read");
        let mut running = Tally::new(t0, Reading::Absent);
        let live = Activity {
            cases_started: 1,
            cases_live: 1,
            ..Activity::default()
        };
        running.add(at(t0, 100), sample(Reading::Absent, live));
        assert_eq!(running.busy(), None, "its CPU is not known yet");
        // Cases alone measure a target whose slice never held a process.
        let mut cases_only = Tally::new(t0, Reading::Absent);
        cases_only.add(at(t0, 100), sample(Reading::Absent, live));
        let done = Activity {
            cases_live: 0,
            case_usec: 40_000,
            ..live
        };
        cases_only.add(at(t0, 200), sample(Reading::Absent, done));
        assert_eq!(
            cases_only.busy().map(|b| b.cpu),
            Some(Duration::from_millis(40))
        );
        // An unread slice stays unknown whatever the cases say.
        let mut no_slice = Tally::new(t0, Reading::Unknown);
        no_slice.add(at(t0, 100), sample(Reading::Unknown, done));
        assert_eq!(no_slice.busy(), None);
    }

    #[test]
    fn a_second_pass_counts_only_the_cases_that_ended_in_it() {
        let earlier = Activity {
            cases_started: 3,
            case_usec: 5_000_000,
            ..Activity::default()
        };
        let t0 = Instant::now();
        let mut tally = Tally::new(t0, sample(Reading::Usec(10), earlier));
        let live = Activity {
            cases_started: 4,
            cases_live: 1,
            ..earlier
        };
        tally.add(at(t0, 100), sample(Reading::Usec(10), live));
        let done = Activity {
            cases_live: 0,
            case_usec: 5_250_000,
            ..live
        };
        tally.add(at(t0, 200), sample(Reading::Usec(10), done));
        let busy = tally.busy().expect("measured");
        assert_eq!(busy.cpu, Duration::from_millis(250));
        assert_eq!(busy.waiting, Duration::ZERO, "a case ran throughout");
    }
}
