//! How busy a target's processes kept the CPU: the CPU time its cgroup slice charged, and the
//! time in which none of them ran, from the slice's `cpu.stat` sampled while the target ran.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the counter is read while a target runs.
const EVERY: Duration = Duration::from_millis(100);

/// What one target's processes did with the CPU while it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Busy {
    /// CPU time, every core summed.
    pub cpu: Duration,
    /// Time in which no process of the target used a CPU: each sample's interval less the CPU
    /// time charged in it, never below zero. Exact while at most one core ran at a time, and a
    /// lower bound when more did, because a burst on many cores looks like one busy core.
    pub waiting: Duration,
}

impl Busy {
    /// Two passes of one target, or its parts, together.
    pub fn and(self, other: Self) -> Self {
        Self {
            cpu: self.cpu + other.cpu,
            waiting: self.waiting + other.waiting,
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

impl super::Launcher {
    /// The target's slice, for a reader on another thread.
    pub fn slice(&self) -> Option<std::sync::Arc<super::Slice>> {
        super::lock(&self.slice).clone()
    }
}

/// The CPU counter of `slice` now, or unknown with no slice.
pub fn reading(slice: Option<&super::Slice>) -> Reading {
    match slice.map(super::Slice::cpu_usec) {
        Some(Ok(Some(usec))) => Reading::Usec(usec),
        Some(Ok(None)) => Reading::Absent,
        None | Some(Err(_)) => Reading::Unknown,
    }
}

/// The samples of one target summed. Times are passed in, so it is tested on a fake clock.
#[derive(Debug)]
pub struct Tally {
    last_at: Instant,
    cpu_usec: u64,
    waiting: Duration,
    seen: bool,
    unknown: bool,
}

impl Tally {
    pub fn new(at: Instant) -> Self {
        Self {
            last_at: at,
            cpu_usec: 0,
            waiting: Duration::ZERO,
            seen: false,
            unknown: false,
        }
    }

    pub fn add(&mut self, at: Instant, reading: Reading) {
        let cpu = match reading {
            Reading::Unknown => {
                self.unknown = true;
                self.cpu_usec
            }
            Reading::Absent => self.cpu_usec,
            Reading::Usec(usec) => {
                self.seen = true;
                usec.max(self.cpu_usec)
            }
        };
        let spent = at.saturating_duration_since(self.last_at);
        let charged = Duration::from_micros(cpu - self.cpu_usec);
        self.waiting += spent.saturating_sub(charged);
        self.last_at = at;
        self.cpu_usec = cpu;
    }

    /// `None` unless the cgroup was read at least once and no read failed, because a missed
    /// read could hide CPU time, and a target that never had a cgroup was not measured.
    pub fn busy(&self) -> Option<Busy> {
        (self.seen && !self.unknown).then(|| Busy {
            cpu: Duration::from_micros(self.cpu_usec),
            waiting: self.waiting,
        })
    }
}

/// Runs `work` while a second thread reads the CPU counter every 100 ms, and reads it once more
/// when the work returns. Unknown when no thread could be started.
pub fn watched<T>(
    read: &(dyn Fn() -> Reading + Sync),
    work: impl FnOnce() -> T,
) -> (T, Option<Busy>) {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut tally = Tally::new(Instant::now());
        let sampler = std::thread::Builder::new()
            .name("fast-gate cpu".into())
            .spawn_scoped(scope, || {
                while !stop.load(Ordering::Relaxed) {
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
        self.stop.store(true, Ordering::Relaxed);
        if let Some(sampler) = &self.sampler {
            sampler.unpark();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn waiting_is_the_time_no_cpu_was_charged() {
        let t0 = Instant::now();
        let mut tally = Tally::new(t0);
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
        let mut never = Tally::new(t0);
        never.add(at(t0, 100), Reading::Absent);
        never.add(at(t0, 200), Reading::Absent);
        assert_eq!(never.busy(), None, "no cgroup was ever read");
        let mut missed = Tally::new(t0);
        missed.add(at(t0, 100), Reading::Usec(50_000));
        missed.add(at(t0, 200), Reading::Unknown);
        missed.add(at(t0, 300), Reading::Usec(90_000));
        assert_eq!(missed.busy(), None, "one failed read hides CPU time");
        assert_eq!(both(Some(Busy::default()), None), None);
    }

    #[test]
    fn a_panic_in_the_work_stops_the_sampler_and_reaches_the_caller() {
        let read = || Reading::Absent;
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            watched(&read, || panic!("the work failed"))
        }));
        assert!(caught.is_err(), "the panic comes back instead of a hang");
    }

    #[test]
    fn the_watch_reads_while_the_work_runs_and_once_after() {
        let reads = std::sync::atomic::AtomicU64::new(0);
        let read = || Reading::Usec(1_000 * reads.fetch_add(1, Ordering::Relaxed));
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
}
