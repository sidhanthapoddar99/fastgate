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

/// Samples the machine's load once a second while a run lasts.
pub struct LoadWatch {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Seen>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// What the watch saw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// The highest one-minute load average per CPU.
    pub load_max: Option<f64>,
    pub over_full: bool,
}

impl LoadWatch {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (s, w) = (Arc::clone(&stop), Arc::clone(&seen));
        let handle = std::thread::spawn(move || {
            let cpus = std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64);
            while !s.load(Ordering::Relaxed) {
                if let Ok(mut seen) = w.lock() {
                    sample(&mut seen, cpus);
                }
                for _ in 0..10 {
                    if s.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self {
            stop,
            seen,
            handle: Some(handle),
        }
    }

    /// What has been seen so far.
    pub fn seen(&self) -> Seen {
        self.seen.lock().map(|s| *s).unwrap_or_default()
    }

    /// Stops the watch and returns what it saw.
    pub fn stop(mut self) -> Seen {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.seen()
    }
}

fn sample(seen: &mut Seen, cpus: f64) {
    if let Some(load) = loadavg().map(|l| l / cpus) {
        seen.load_max = Some(seen.load_max.map_or(load, |m: f64| m.max(load)));
        seen.over_full |= load > OVER_FULL_LOAD;
    }
    if let Some(share) = available_memory_share() {
        seen.over_full |= share < OVER_FULL_MEMORY;
    }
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
    fn the_watch_reads_the_load() {
        let w = LoadWatch::start();
        std::thread::sleep(Duration::from_millis(50));
        assert!(w.stop().load_max.is_some());
    }
}
