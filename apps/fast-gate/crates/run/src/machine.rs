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
    seen: Arc<Mutex<[Seen; 2]>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// What the watch saw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// The highest one-minute load average per CPU.
    pub load_max: Option<f64>,
    pub over_full: bool,
}

/// Which of the watch's two records.
const RUN: usize = 0;
const WINDOW: usize = 1;

impl LoadWatch {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new([Seen::default(); 2]));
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
        self.seen.lock().map(|s| s[WINDOW]).unwrap_or_default()
    }

    /// What has been seen so far in the whole run.
    pub fn seen(&self) -> Seen {
        self.seen.lock().map(|s| s[RUN]).unwrap_or_default()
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

/// Clears the window's record and keeps the run's.
fn forget_window(seen: &Mutex<[Seen; 2]>) {
    if let Ok(mut s) = seen.lock() {
        s[WINDOW] = Seen::default();
    }
}

/// Takes one sample and adds it to both records.
fn record(seen: &Mutex<[Seen; 2]>) {
    let cpus = std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64);
    let load = loadavg().map(|l| l / cpus);
    let over = over_full(
        load,
        available_memory_share(),
        pressure("cpu", "some"),
        pressure("memory", "full"),
    );
    if let Ok(mut s) = seen.lock() {
        for r in s.iter_mut() {
            if let Some(l) = load {
                r.load_max = Some(r.load_max.map_or(l, |m: f64| m.max(l)));
            }
            r.over_full |= over;
        }
    }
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

/// The `avg10` of one line of `/proc/pressure/<resource>`, as a percentage.
fn pressure(resource: &str, line: &str) -> Option<f64> {
    let text = std::fs::read_to_string(format!("/proc/pressure/{resource}")).ok()?;
    avg10(&text, line)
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
mod tests {
    use super::*;

    #[test]
    fn no_queue_reserves_nothing_and_says_so() {
        let share = NoQueue
            .reserve(&Need {
                threads: 2,
                connections: 0,
            })
            .expect("share");
        assert_eq!(share.queue(), "none");
        assert!((1..=2).contains(&share.width()));
    }

    #[test]
    fn pressure_reads_avg10_and_any_full_signal_makes_the_machine_over_full() {
        let text = "some avg10=61.20 avg60=3.00 avg300=1.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
        assert_eq!(avg10(text, "some"), Some(61.2));
        assert_eq!(avg10(text, "full"), Some(0.0));
        assert!(
            over_full(Some(0.2), Some(0.5), Some(61.2), Some(0.0)),
            "a CPU burst the load average has not seen"
        );
        assert!(over_full(None, None, None, Some(10.0)));
        assert!(!over_full(Some(0.2), Some(0.5), Some(5.0), Some(0.0)));
        assert!(
            !over_full(None, None, None, None),
            "no reading says nothing"
        );
    }

    #[test]
    fn a_new_window_forgets_the_last_targets_load_and_the_run_keeps_it() {
        let busy = Seen {
            load_max: Some(3.0),
            over_full: true,
        };
        let seen = Mutex::new([busy; 2]);
        forget_window(&seen);
        let s = seen.lock().expect("lock");
        assert_eq!(s[WINDOW], Seen::default());
        assert_eq!(s[RUN], busy);
    }

    #[test]
    fn the_watch_reads_the_load() {
        let w = LoadWatch::start();
        std::thread::sleep(Duration::from_millis(50));
        assert!(w.stop().load_max.is_some());
    }
}
