//! How busy a target's processes kept the CPU: the CPU time its cgroup slice charged, the CPU its
//! native cases used, which run outside that slice and report their CPU when they end, and the
//! time in which none of them ran, from the slice's `cpu.stat` and the launcher's own record,
//! sampled while the target ran. The same sampler takes the mean of the memory the slice held.

pub mod memory;

use memory::{Average, Held};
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

/// What one span of a target used. A memory that was never read leaves the CPU known, and the
/// other way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Used {
    pub busy: Option<Busy>,
    pub memory: Option<Average>,
}

impl Used {
    /// Two passes of one target together: each part known only when both measured it.
    pub fn and(self, other: Self) -> Self {
        Self {
            busy: both(self.busy, other.busy),
            memory: memory::both(self.memory, other.memory),
        }
    }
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

    /// The CPU that the target's slice was charged since `before`, an earlier reading of it.
    /// `None` where either is not known.
    pub fn charged_since(&self, before: Reading) -> Option<Duration> {
        let before = match before {
            Reading::Usec(usec) => usec,
            // Its first process had not started.
            Reading::Absent => 0,
            Reading::Unknown => return None,
        };
        match self.charged() {
            Reading::Usec(now) => now.checked_sub(before).map(Duration::from_micros),
            Reading::Absent | Reading::Unknown => None,
        }
    }

    /// The slice's CPU counter now.
    pub fn charged(&self) -> Reading {
        reading(self.slice().as_deref())
    }

    /// A reader of the memory the slice holds, for the sampler.
    pub fn memory_reader(&self) -> impl Fn() -> Option<u64> + Send + Sync + use<> {
        let slice = self.slice();
        move || slice.as_deref()?.memory_bytes()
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
/// the work starts to one more when it returns. On the same reads it asks `memory` for the bytes
/// the slice holds, about once a second, and calls `look`. Unknown when no thread could be started.
pub fn watched<T>(
    read: &(dyn Fn() -> Sample + Sync),
    memory: &(dyn Fn() -> Option<u64> + Sync),
    look: &(dyn Fn(Instant) + Sync),
    work: impl FnOnce() -> T,
) -> (T, Used) {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (at, first) = (Instant::now(), read());
        let mut tally = Tally::new(at, first);
        let mut held = Held::default();
        held.add(at, first.slice, memory);
        let sampler = std::thread::Builder::new()
            .name("fastgate cpu".into())
            .spawn_scoped(scope, || {
                while !stop.load(Ordering::Acquire) {
                    std::thread::park_timeout(EVERY);
                    let (at, sample) = (Instant::now(), read());
                    tally.add(at, sample);
                    // Once the work ended, the slice holds only what its processes left behind.
                    if !stop.load(Ordering::Acquire) {
                        held.add(at, sample.slice, memory);
                        look(at);
                    }
                }
                (tally, held)
            });
        // Stops the sampler even when the work panics, because the scope waits for it.
        let stopper = Stopper {
            stop: &stop,
            sampler: sampler.as_ref().ok().map(|s| s.thread().clone()),
        };
        let out = work();
        drop(stopper);
        let used = sampler.ok().and_then(|sampler| {
            let (mut tally, held) = sampler.join().ok()?;
            let at = Instant::now();
            tally.add(at, read());
            Some(Used {
                busy: tally.busy(),
                memory: held.average(at),
            })
        });
        (out, used.unwrap_or_default())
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
mod tests;
