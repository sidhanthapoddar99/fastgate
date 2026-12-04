//! The run's share of the machine, and how loaded the machine was while it ran.
//!
//! A run asks [`Machine::reserve`] for its share before any prepare step, and holds the [`Share`]
//! until every target's process tree has retired, not only until its top process exits. The
//! CLI supplies a machine-queue implementation of [`Machine`]. Library callers using
//! [`NoQueue`] get an explicit warning when no resources were reserved.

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
    fn reserve(&self, need: &Need) -> fastgate_diag::Result<Box<dyn Share>>;
}

/// Checks whether the queue can still start work for a held share.
pub type WorkCheck = Arc<
    dyn Fn(
            fastgate_process::process::owned::WorkPhase,
            Option<std::time::Instant>,
            &mut dyn FnMut() -> fastgate_diag::Result<()>,
        ) -> fastgate_diag::Result<()>
        + Send
        + Sync,
>;

/// Pin a unit before allowing work, then read its kill evidence after retirement.
pub type UnitCheck = Box<dyn FnOnce() -> Result<(), String> + Send>;
pub type HoldUnit =
    fn(&std::path::Path, Option<std::time::Instant>, ScopeMemory) -> Result<UnitCheck, String>;

#[derive(Clone, Copy)]
pub enum ScopeMemory {
    KillOnOom,
    SeparateRecorder,
}

/// A held share. The run drops it only after its process trees retire.
pub trait Share {
    /// How many test processes the run may start at once.
    fn width(&self) -> u32;
    /// The verified memory limit of a native gate's target allocation, in bytes.
    fn gate_memory(&self) -> Option<u64> {
        None
    }
    /// The queue that granted the share, or `none`.
    fn queue(&self) -> &str;
    /// Runtime bindings supplied by the verified lease.
    fn lease_env(&self) -> &[(String, String)] {
        &[]
    }
    /// The memory check to make before each producer or prepare command is started.
    fn work_check(&self) -> Option<WorkCheck> {
        None
    }
    /// The evidence collector for the run's own systemd units.
    fn hold_unit(&self) -> Option<HoldUnit> {
        None
    }
    /// The cgroup the queue owns around the runner and all of its producer slices.
    fn slice(&self) -> Option<&std::path::Path> {
        None
    }
}

// Round twice the 736 MiB case-phase peak (including the runner) up to a multiple of 256 MiB.
pub const RUST_CASE_BYTES: u64 = 1536 << 20;
// A compiler job shares the memory cap with its linker, artifacts and page cache.
pub(crate) const CARGO_JOB_BYTES: u64 = 2 << 30;

pub(crate) fn memory_width(share: &dyn Share, bytes_per_slot: u64) -> u32 {
    let width = share.width();
    share.gate_memory().map_or(width, |memory| {
        (memory / bytes_per_slot).min(u64::from(width)) as u32
    })
}

/// No queue: nothing is reserved, and the width is the machine's thread count, capped by the need.
pub struct NoQueue;

struct Unreserved {
    width: u32,
}

impl Machine for NoQueue {
    fn reserve(&self, need: &Need) -> fastgate_diag::Result<Box<dyn Share>> {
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
    pub fn pressure(self) -> Result<bool, &'static str> {
        if self.unread {
            Err("the target's machine pressure could not be read for its whole window")
        } else {
            Ok(self.over_full)
        }
    }
}

/// The watch's two records. Sampling and resetting them share one lock, so the final
/// snapshot includes every sample that began in the target's window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Records {
    run: Seen,
    window: Option<Seen>,
    pressure_files: PressureFiles,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PressureFiles {
    cpu: bool,
    memory: bool,
}

impl LoadWatch {
    pub fn start() -> Result<Self, String> {
        Self::start_with(|watch| {
            std::thread::Builder::new()
                .name("fastgate pressure".into())
                .spawn(watch)
        })
    }

    pub(crate) fn start_with(
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Records::default()));
        let (s, w) = (Arc::clone(&stop), Arc::clone(&seen));
        let handle = spawn(Box::new(move || {
            // One sample a second. Stopping unparks the thread.
            while !s.load(Ordering::Relaxed) {
                record(&w, sample);
                std::thread::park_timeout(Duration::from_secs(1));
            }
        }))
        .map_err(|e| format!("the machine-pressure watcher could not start: {e}"))?;
        Ok(Self {
            stop,
            seen,
            handle: Some(handle),
        })
    }

    /// Starts a new target's window, with a sample taken now.
    pub fn begin_window(&self) {
        forget_window(&self.seen);
        record(&self.seen, sample);
    }

    /// What the current target's window has seen, with a sample taken now.
    pub fn window(&self) -> Seen {
        take_window(&self.seen, sample)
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
        s.window = Some(Seen::default());
    }
}

/// The read and its commit hold the same lock as the window's final snapshot.
fn record(seen: &Mutex<Records>, read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>) {
    let Ok(mut records) = seen.lock() else { return };
    read_sample(&mut records, read);
}

fn take_window(
    seen: &Mutex<Records>,
    read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>,
) -> Seen {
    let Ok(mut records) = seen.lock() else {
        return UNREAD;
    };
    read_sample(&mut records, read);
    records.window.take().unwrap_or(UNREAD)
}

fn read_sample(
    records: &mut Records,
    read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>,
) {
    let value = read(&mut records.pressure_files);
    add_sample(records, value);
}

fn add_sample(s: &mut Records, value: Result<(f64, bool), ()>) {
    let (load, over, unread) = match value {
        Ok((load, over)) => (Some(load), over, false),
        Err(()) => (None, false, true),
    };
    take(&mut s.run, load, over, unread);
    if let Some(window) = &mut s.window {
        take(window, load, over, unread);
    }
}

fn sample(files: &mut PressureFiles) -> Result<(f64, bool), ()> {
    let cpus = std::thread::available_parallelism().map_err(|_| ())?.get() as f64;
    let load = loadavg().ok_or(())? / cpus;
    let memory = available_memory_share().ok_or(())?;
    let cpu = pressure("cpu", "some", &mut files.cpu);
    let mem = pressure("memory", "full", &mut files.memory);
    let (cpu, mem) = (cpu?, mem?);
    let over = over_full(Some(load), Some(memory), cpu, mem);
    Ok((load, over))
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
fn pressure(resource: &str, line: &str, seen: &mut bool) -> Result<Option<f64>, ()> {
    match std::fs::read_to_string(format!("/proc/pressure/{resource}")) {
        Ok(text) => {
            *seen = true;
            avg10(&text, line).map(Some).ok_or(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !*seen => Ok(None),
        Err(_) => Err(()),
    }
}

fn avg10(text: &str, line: &str) -> Option<f64> {
    let value: f64 = text
        .lines()
        .find(|l| l.starts_with(line))?
        .split_whitespace()
        .find_map(|f| f.strip_prefix("avg10="))?
        .parse()
        .ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

fn loadavg() -> Option<f64> {
    let value: f64 = std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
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
    let (available, total) = (field("MemAvailable:")?, field("MemTotal:")?);
    let share = available / total;
    (total.is_finite() && total > 0.0 && (0.0..=1.0).contains(&share)).then_some(share)
}

#[cfg(test)]
mod tests;
