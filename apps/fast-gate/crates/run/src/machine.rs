//! The run's share of the machine, and how loaded the machine was while it ran.
//!
//! A run asks [`Machine::reserve`] for its share before any prepare step, and holds the [`Share`]
//! until every target's process tree has retired, not only until its top process exits. The
//! machine queue implements [`Machine`]; until it is wired in, [`NoQueue`] reserves nothing and
//! says so, never silently.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a run asks of the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need {
    /// Test processes at once, at most.
    pub threads: u32,
    /// Database connections at once.
    pub connections: u32,
}

/// The point where a run asks for its share of the machine.
pub trait Machine {
    fn reserve(&self, need: &Need) -> fast_gate_diag::Result<Box<dyn Share>>;
}

/// A held share. Dropping it gives the share back, so the run drops it only after its process
/// trees retired.
pub trait Share {
    /// How many test processes the run may start at once.
    fn width(&self) -> u32;
    /// The queue that granted the share, or `none`.
    fn queue(&self) -> &str;
}

/// No queue: nothing is reserved, and the width is the machine's thread count, capped by the need.
pub struct NoQueue;

struct Unreserved {
    width: u32,
}

impl Machine for NoQueue {
    fn reserve(&self, need: &Need) -> fast_gate_diag::Result<Box<dyn Share>> {
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX));
        Ok(Box::new(Unreserved {
            width: threads.min(need.threads.max(1)),
        }))
    }
}

impl Share for Unreserved {
    fn width(&self) -> u32 {
        self.width
    }
    fn queue(&self) -> &str {
        "none"
    }
}

/// The machine counts as over-full when the one-minute load average per CPU passes this, because
/// then runnable work waits for a CPU and a case's own time grows with the load, not the test.
pub const OVER_FULL_LOAD: f64 = 1.5;

/// ... or when the available memory falls below this share of the total, because the kernel then
/// reclaims and swaps and every process slows.
pub const OVER_FULL_MEMORY: f64 = 0.05;

/// ... or when some task waited for a CPU for this share of the last 10 s, from
/// `/proc/pressure/cpu`. The load average lags by tens of seconds; pressure shows a burst that
/// starts and ends inside one short target.
pub const OVER_FULL_CPU_PRESSURE: f64 = 50.0;

/// ... or when every task stalled on memory for this share of the last 10 s, the queue's own
/// pressure stop.
pub const OVER_FULL_MEMORY_PRESSURE: f64 = 10.0;

/// Samples the machine's load once a second while a run lasts, for the whole run and for the
/// window of the target that runs now, so one busy moment never judges another target's cases.
pub struct LoadWatch {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Records>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// What the watch saw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// The highest one-minute load average per CPU.
    pub load_max: Option<f64>,
    pub over_full: bool,
    /// Some sample could not be read, so the machine may have been over-full unseen.
    pub unread: bool,
}

impl Seen {
    /// Whether the machine was over-full, or could not be seen well enough to say it was not.
    pub fn busy_or_unknown(&self) -> bool {
        self.over_full || self.unread
    }
}

/// The watch's two records, and which window is current: a sample begun in one window counts for
/// that window alone, so one that ends after the next target's window began adds to the run's
/// record and never to the new window's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Records {
    run: Seen,
    window: Seen,
    /// Raised each time a window begins.
    generation: u64,
}

impl LoadWatch {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Records::default()));
        let (s, w) = (Arc::clone(&stop), Arc::clone(&seen));
        let handle = std::thread::spawn(move || {
            // One sample a second; `stop` unparks the thread, so stopping costs no wait.
            while !s.load(Ordering::Relaxed) {
                record(&w);
                std::thread::park_timeout(Duration::from_secs(1));
            }
        });
        Self {
            stop,
            seen,
            handle: Some(handle),
        }
    }

    /// Starts a new target's window, with a sample taken now.
    pub fn begin_window(&self) {
        forget_window(&self.seen);
        record(&self.seen);
    }

    /// What the current target's window has seen, with a sample taken now.
    pub fn window(&self) -> Seen {
        record(&self.seen);
        self.seen.lock().map_or(UNREAD, |s| s.window)
    }

    /// What has been seen so far in the whole run.
    pub fn seen(&self) -> Seen {
        self.seen.lock().map_or(UNREAD, |s| s.run)
    }

    /// Stops the watch and returns what the whole run saw.
    pub fn stop(mut self) -> Seen {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
        self.seen()
    }
}

/// What a record that cannot be read says: nothing is known.
const UNREAD: Seen = Seen {
    load_max: None,
    over_full: false,
    unread: true,
};

/// Clears the window's record and keeps the run's. A record that cannot be reached is left as it
/// is, and the next look at it says nothing is known.
fn forget_window(seen: &Mutex<Records>) {
    if let Ok(mut s) = seen.lock() {
        s.window = Seen::default();
        s.generation += 1;
    }
}

/// Takes one sample and adds it to the run's record, and to the window's when no new window began
/// while it was taken.
fn record(seen: &Mutex<Records>) {
    let Ok(generation) = seen.lock().map(|s| s.generation) else {
        return;
    };
    let cpus = std::thread::available_parallelism().map(|n| n.get() as f64);
    let load = match (loadavg(), cpus) {
        (Some(l), Ok(c)) => Some(l / c),
        _ => None,
    };
    let memory = available_memory_share();
    let (cpu, mem) = (pressure("cpu", "some"), pressure("memory", "full"));
    let unread = load.is_none() || memory.is_none() || cpu.is_err() || mem.is_err();
    let over = over_full(load, memory, cpu.unwrap_or(None), mem.unwrap_or(None));
    add(seen, generation, load, over, unread);
}

/// Adds one sample, begun in window `generation`, to the records.
fn add(seen: &Mutex<Records>, generation: u64, load: Option<f64>, over: bool, unread: bool) {
    let Ok(mut s) = seen.lock() else {
        return;
    };
    take(&mut s.run, load, over, unread);
    if s.generation == generation {
        take(&mut s.window, load, over, unread);
    }
}

fn take(r: &mut Seen, load: Option<f64>, over: bool, unread: bool) {
    if let Some(l) = load {
        r.load_max = Some(r.load_max.map_or(l, |m: f64| m.max(l)));
    }
    r.over_full |= over;
    r.unread |= unread;
}

/// Whether one sample says the machine is over-full. A reading that is missing says nothing.
fn over_full(
    load: Option<f64>,
    memory: Option<f64>,
    cpu_pressure: Option<f64>,
    memory_pressure: Option<f64>,
) -> bool {
    load.is_some_and(|l| l > OVER_FULL_LOAD)
        || memory.is_some_and(|m| m < OVER_FULL_MEMORY)
        || cpu_pressure.is_some_and(|p| p >= OVER_FULL_CPU_PRESSURE)
        || memory_pressure.is_some_and(|p| p >= OVER_FULL_MEMORY_PRESSURE)
}

/// The `avg10` of one line of `/proc/pressure/<resource>`, as a percentage: `Ok(None)` on a kernel
/// that keeps no pressure, which the load average and memory then stand for, and an error when
/// the file is there but cannot be read.
fn pressure(resource: &str, line: &str) -> Result<Option<f64>, ()> {
    match std::fs::read_to_string(format!("/proc/pressure/{resource}")) {
        Ok(text) => avg10(&text, line).map(Some).ok_or(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn avg10(text: &str, line: &str) -> Option<f64> {
    text.lines()
        .find(|l| l.starts_with(line))?
        .split_whitespace()
        .find_map(|f| f.strip_prefix("avg10="))?
        .parse()
        .ok()
}

fn loadavg() -> Option<f64> {
    std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn available_memory_share() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<f64> {
        text.lines()
            .find(|l| l.starts_with(name))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    Some(field("MemAvailable:")? / field("MemTotal:")?)
}

#[cfg(test)]
mod tests;
